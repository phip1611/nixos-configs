//! Which host directories a VM gets, and where.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Shared with all VMs at the same path, for worktrees and file exchange.
pub const SHARED_TMP: &str = "/tmp/agent-vm";
/// Where the host's `~/.cargo/bin` appears in the guest. Must match
/// `guest.nix`.
const HOST_CARGO_BIN: &str = "/run/agent-vm/host-cargo-bin";
/// Where the host's Claude sessions of the current directory appear in the
/// guest. `guest-setup.sh` imports them.
const HOST_SESSIONS: &str = "/run/agent-vm/host-sessions";

/// A host directory that the guest mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// The directory on the host.
    pub host: PathBuf,
    /// The mount point in the guest. Mostly the same path as on the host.
    pub guest: PathBuf,
    /// Read-write instead of read-only.
    pub writable: bool,
    /// The host rarely changes it while a VM runs, e.g. toolchains. Thus,
    /// the guest may cache it without asking the host again.
    pub rarely_changes: bool,
}

impl Share {
    fn same_path(path: PathBuf, writable: bool) -> Self {
        Self {
            host: path.clone(),
            guest: path,
            writable,
            rarely_changes: false,
        }
    }
}

pub struct Inputs<'a> {
    pub home: &'a Path,
    pub state_home: &'a Path,
    pub cwd: &'a Path,
    pub ro_dirs: &'a [PathBuf],
    pub rw_dirs: &'a [PathBuf],
}

/// Returns all shares, parents before children.
pub fn plan(inputs: &Inputs) -> Result<Vec<Share>> {
    let home = inputs.home;
    // Secrets, and code that the host runs. Never shared by the user.
    let protected = [
        home.join(".cargo"),
        home.join(".claude"),
        home.join(".codex"),
        home.join(".config/agent-vm"),
        home.join(".config/gh"),
        home.join(".config/opencode"),
        home.join(".gnupg"),
        home.join(".local/share/keyrings"),
        home.join(".local/share/opencode"),
        home.join(".rustup"),
        home.join(".ssh"),
        inputs.state_home.to_owned(),
    ];
    let check = |path: &Path| -> Result<PathBuf> {
        let path = path
            .canonicalize()
            .with_context(|| format!("cannot share {}", path.display()))?;
        if !path.is_dir() {
            bail!("cannot share {}: not a directory", path.display());
        }
        for p in &protected {
            if path.starts_with(p) || p.starts_with(&path) {
                bail!(
                    "refusing to share {}: it contains or lies inside {}",
                    path.display(),
                    p.display()
                );
            }
        }
        Ok(path)
    };

    // Writable: the current project (its Git repository, if any) and
    // --dir-rw.
    let mut writable = Vec::new();
    match find_repo(inputs.cwd) {
        Some(repo) => {
            writable.push(check(&repo.root)?);
            if let Some(common_dir) = repo.common_dir {
                writable.push(check(&common_dir)?);
            }
        }
        None => writable.push(check(inputs.cwd)?),
    }
    for dir in inputs.rw_dirs {
        writable.push(check(dir)?);
    }
    let read_only = inputs
        .ro_dirs
        .iter()
        .map(|d| check(d))
        .collect::<Result<Vec<_>>>()?;

    let mut shares = vec![Share {
        host: inputs.state_home.to_owned(),
        guest: home.to_owned(),
        writable: true,
        rarely_changes: false,
    }];
    shares.push(Share::same_path(shared_tmp()?, true));
    for dir in writable {
        add_unless_covered(&mut shares, dir, true);
    }
    for dir in read_only {
        add_unless_covered(&mut shares, dir, false);
    }

    // Host toolchains, read-only because the host runs code from them.
    let rustup = home.join(".rustup");
    if rustup.is_dir() {
        shares.push(Share {
            rarely_changes: true,
            ..Share::same_path(rustup, false)
        });
    }
    let cargo_bin = home.join(".cargo/bin");
    if cargo_bin.is_dir() {
        shares.push(Share {
            host: cargo_bin,
            guest: HOST_CARGO_BIN.into(),
            writable: false,
            rarely_changes: true,
        });
    }
    let skills = home.join(".claude/skills");
    if skills.is_dir() {
        shares.push(Share::same_path(skills, false));
    }
    let sessions = home.join(".claude/projects").join(project_key(inputs.cwd));
    if sessions.is_dir() {
        shares.push(Share {
            host: sessions,
            guest: HOST_SESSIONS.into(),
            writable: false,
            rarely_changes: false,
        });
    }

    // Parents first, so that children are mounted on top of them.
    shares.sort_by_key(|s| s.guest.components().count());
    Ok(shares)
}

/// Claude Code's directory name for a project in `~/.claude/projects`: the
/// absolute path with every character except ASCII letters and digits
/// replaced by `-`.
pub fn project_key(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Adds `dir` unless a share already makes it at least as accessible.
fn add_unless_covered(shares: &mut Vec<Share>, dir: PathBuf, writable: bool) {
    let covered = shares
        .iter()
        .any(|s| s.host == s.guest && dir.starts_with(&s.guest) && (s.writable || !writable));
    if !covered {
        shares.push(Share::same_path(dir, writable));
    }
}

/// Creates `/tmp/agent-vm` or checks that the user owns it. Another local
/// user could have created it first.
fn shared_tmp() -> Result<PathBuf> {
    let path = PathBuf::from(SHARED_TMP);
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).context("cannot create /tmp/agent-vm"),
    }
    let meta = fs::symlink_metadata(&path)?;
    // SAFETY: getuid() cannot fail.
    let uid = unsafe { libc::getuid() };
    if !meta.is_dir() || meta.uid() != uid {
        bail!("{SHARED_TMP} must be a directory owned by you");
    }
    Ok(path)
}

/// The current project: the Git repository that contains `cwd`, or `cwd`.
pub fn project_dir(cwd: &Path) -> PathBuf {
    find_repo(cwd).map_or_else(|| cwd.to_owned(), |repo| repo.root)
}

#[derive(Debug, PartialEq, Eq)]
struct Repo {
    root: PathBuf,
    /// For a worktree: the main repository's Git directory, with objects
    /// and refs. It usually lies outside `root`.
    common_dir: Option<PathBuf>,
}

/// Finds the Git repository or worktree that contains `dir`. Doesn't run
/// `git`: the repository is untrusted, and its config could run commands.
fn find_repo(dir: &Path) -> Option<Repo> {
    for root in dir.ancestors() {
        let dot_git = root.join(".git");
        if dot_git.is_dir() {
            return Some(Repo {
                root: root.to_owned(),
                common_dir: None,
            });
        }
        if dot_git.is_file() {
            return Some(Repo {
                root: root.to_owned(),
                common_dir: worktree_common_dir(&dot_git),
            });
        }
    }
    None
}

/// Returns the main Git directory of a worktree, or `None` if `dot_git`
/// doesn't belong to a valid worktree.
///
/// A VM can write `.git` files and Git metadata in its writable shares, and
/// the result is shared read-write. So, like Git itself, only accept a real
/// Git directory that links back to this worktree. Otherwise, a VM could
/// get any host directory shared on the next start.
fn worktree_common_dir(dot_git: &Path) -> Option<PathBuf> {
    let root = dot_git.parent()?;
    let git_dir = root.join(read_small(dot_git)?.strip_prefix("gitdir:")?.trim());
    let git_dir = git_dir.canonicalize().ok()?;
    let common_dir = git_dir.join(read_small(&git_dir.join("commondir"))?.trim());
    let common_dir = common_dir.canonicalize().ok()?;
    let back_link = git_dir.join(read_small(&git_dir.join("gitdir"))?.trim());
    let valid = git_dir.parent() == Some(&common_dir.join("worktrees"))
        && ["HEAD", "objects", "refs"]
            .iter()
            .all(|e| common_dir.join(e).exists())
        && back_link.canonicalize().ok()? == dot_git.canonicalize().ok()?;
    valid.then_some(common_dir)
}

/// Reads a small regular file. Git metadata can be untrusted: a FIFO would
/// block, and a link to `/dev/zero` would never end.
fn read_small(path: &Path) -> Option<String> {
    const MAX_LEN: u64 = 4096;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut content = String::new();
    file.take(MAX_LEN).read_to_string(&mut content).ok()?;
    Some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_key_matches_claude_code() {
        assert_eq!(
            project_key(Path::new("/home/user/my.project-1")),
            "-home-user-my-project-1"
        );
    }

    #[test]
    fn covered_shares_are_skipped() {
        let mut shares = vec![Share::same_path("/a".into(), false)];
        add_unless_covered(&mut shares, "/a/b".into(), false);
        add_unless_covered(&mut shares, "/a/c".into(), true);
        assert_eq!(
            shares,
            [
                Share::same_path("/a".into(), false),
                Share::same_path("/a/c".into(), true)
            ]
        );
    }
}
