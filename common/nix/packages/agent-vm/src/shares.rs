//! Which host directories a VM gets, and where.

use anyhow::{Context, Result, bail};
use std::fs;
use std::io::{self, Read};
use std::iter;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Shared with all VMs at the same path, for worktrees and file exchange.
pub(crate) const SHARED_TMP: &str = "/tmp/agent-vm";
/// Where the host's `~/.cargo/bin` appears in the guest. Must match
/// `guest.nix`.
const HOST_CARGO_BIN: &str = "/run/agent-vm/host-cargo-bin";
/// Where the host's Claude sessions of the current directory appear in the
/// guest. `guest-setup.sh` imports them.
const HOST_SESSIONS: &str = "/run/agent-vm/host-sessions";
/// Claude Code shortens longer project keys and appends a hash.
const MAX_PROJECT_KEY: usize = 200;

/// A host directory that the guest mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Share {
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
    /// A share at the same path in the guest as on the host.
    fn same_path(path: PathBuf, writable: bool) -> Self {
        Self {
            host: path.clone(),
            guest: path,
            writable,
            rarely_changes: false,
        }
    }
}

/// What `plan()` derives the shares from.
pub(crate) struct Inputs<'a> {
    /// The user's home directory on the host.
    pub home: &'a Path,
    /// The host directory behind the guest's home directory. It keeps
    /// the guest's home across VMs.
    pub state_home: &'a Path,
    /// The directory that agent-vm runs in: the current project.
    pub cwd: &'a Path,
    /// Additional read-only directories (`--dir-ro`).
    pub ro_dirs: &'a [PathBuf],
    /// Additional writable directories (`--dir-rw`).
    pub rw_dirs: &'a [PathBuf],
}

/// Returns all shares, parents before children.
pub(crate) fn plan(inputs: &Inputs) -> Result<Vec<Share>> {
    let Inputs {
        home,
        state_home,
        cwd,
        ro_dirs,
        rw_dirs,
    } = *inputs;
    // Secrets, and code that the host runs. Never shared by the user.
    let protected = [
        home.join(".cargo"),
        home.join(".claude"),
        home.join(".codex"),
        home.join(".config/agent-vm"),
        home.join(".config/gh"),
        home.join(".gnupg"),
        home.join(".local/share/keyrings"),
        home.join(".rustup"),
        home.join(".ssh"),
        state_home.to_owned(),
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

    // The guest's home, `/tmp/agent-vm`, and the user's directories, writable
    // ones first: `add_unless_covered()` skips read-only ones inside them.
    let mut shares = {
        // Writable: the current project (its Git repository and all its
        // worktrees, if any) and --dir-rw.
        let mut writable = Vec::new();
        match find_repo(cwd) {
            Some(repo) => {
                let common_dir = repo.common_dir.as_deref();
                for path in missing_worktrees(common_dir.unwrap_or(&repo.root.join(".git"))) {
                    eprintln!(
                        "agent-vm: the Git worktree {} doesn't exist on the host, e.g. because \
                         a VM created it outside of {SHARED_TMP}",
                        path.display()
                    );
                }
                writable.push(check(&repo.root)?);
                if let Some(common_dir) = repo.common_dir {
                    writable.push(check(&common_dir)?);
                }
                // One that can't be shared doesn't stop the VM.
                for worktree in repo.worktrees {
                    match check(&worktree) {
                        Ok(path) => writable.push(path),
                        Err(e) => eprintln!("agent-vm: skipping a worktree: {e:#}"),
                    }
                }
            }
            None => writable.push(check(cwd)?),
        }
        for dir in rw_dirs {
            writable.push(check(dir)?);
        }
        let read_only = ro_dirs
            .iter()
            .map(|d| check(d))
            .collect::<Result<Vec<_>>>()?;

        let mut shares = vec![Share {
            host: state_home.to_owned(),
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
        shares
    };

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
    // Codex writes its own skills to `~/.codex/skills/.system` at each start,
    // so the host's Codex skills appear at `~/.agents/skills`, which Codex
    // also reads. Codex skips hidden directories there, e.g. the host's
    // `.system`.
    let codex_skills = home.join(".codex/skills");
    if codex_skills.is_dir() {
        shares.push(Share {
            host: codex_skills,
            guest: home.join(".agents/skills"),
            writable: false,
            rarely_changes: false,
        });
    }
    if let Some(key) = project_key(cwd) {
        let sessions = home.join(".claude/projects").join(key);
        if sessions.is_dir() {
            shares.push(Share {
                host: sessions,
                guest: HOST_SESSIONS.into(),
                writable: false,
                rarely_changes: false,
            });
        }
    }

    // Parents first, so that children are mounted on top of them.
    shares.sort_by_key(|s| s.guest.components().count());
    Ok(shares)
}

/// Claude Code's directory name for a project in `~/.claude/projects`: the
/// absolute path with every character except ASCII letters and digits
/// replaced by `-`, see "Where transcripts are stored" in
/// <https://code.claude.com/docs/en/sessions>.
///
/// `None` for keys over 200 characters: Claude Code shortens them and
/// appends a hash that isn't documented.
pub(crate) fn project_key(cwd: &Path) -> Option<String> {
    let mut key = String::new();
    for c in cwd.to_string_lossy().chars() {
        if c.is_ascii_alphanumeric() {
            key.push(c);
        } else {
            // Claude Code replaces UTF-16 code units, not characters.
            key.extend(iter::repeat_n('-', c.len_utf16()));
        }
    }
    (key.len() <= MAX_PROJECT_KEY).then_some(key)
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

/// Creates `/tmp/agent-vm`, which all of the user's VMs share read-write,
/// whatever agent they run. If it exists, checks that the user owns it:
/// another local user could have created it first. `mkdir` is atomic, so
/// concurrent starts need no lock, and the sticky bit of `/tmp` keeps other
/// users from replacing it later.
fn shared_tmp() -> Result<PathBuf> {
    let path = PathBuf::from(SHARED_TMP);
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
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
pub(crate) fn project_dir(cwd: &Path) -> PathBuf {
    find_repo(cwd).map_or_else(|| cwd.to_owned(), |repo| repo.root)
}

/// Which directory `find_repo()` picked as the current project, for the
/// log. A VM can create a `.git` in a writable share, and later starts in a
/// subdirectory then share the whole directory read-write, see SECURITY.md.
pub(crate) fn describe_project(cwd: &Path) -> String {
    match find_repo(cwd) {
        None => format!("project {}: not in a Git repository", cwd.display()),
        Some(Repo {
            root,
            common_dir: None,
            ..
        }) => format!("project {}: Git repository", root.display()),
        Some(Repo {
            root,
            common_dir: Some(common_dir),
            ..
        }) => format!(
            "project {}: Git worktree of {}",
            root.display(),
            common_dir.display()
        ),
    }
}

/// A Git repository or worktree, as `find_repo()` finds it.
#[derive(Debug, PartialEq, Eq)]
struct Repo {
    /// The top-level directory, which contains `.git`.
    root: PathBuf,
    /// For a worktree: the main repository's Git directory, with objects
    /// and refs. It usually lies outside `root`.
    common_dir: Option<PathBuf>,
    /// All worktrees of the repository, `root` included, see `worktrees()`.
    worktrees: Vec<PathBuf>,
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
                worktrees: worktrees(&dot_git),
            });
        }
        if dot_git.is_file() {
            let common_dir = worktree_common_dir(&dot_git);
            return Some(Repo {
                root: root.to_owned(),
                worktrees: common_dir.as_deref().map_or_default(worktrees),
                common_dir,
            });
        }
    }
    None
}

/// Returns the main Git directory of a worktree, or `None` if `dot_git`
/// doesn't belong to a valid worktree.
///
/// A VM can write `.git` files and Git metadata in its writable shares, and
/// the result is shared read-write. So only accept a real Git directory,
/// with `HEAD`, `objects`, and `refs` as Git checks, that also links back to
/// this worktree. Git itself doesn't check the back link, but without it, a
/// VM could get any host directory shared on the next start.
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

/// The worktrees of the repository with the Git directory `common_dir`: the
/// main one, unless the repository is bare, and the linked ones. A VM can
/// add linked ones to `common_dir`, so they must pass `worktree_common_dir()`
/// as well: a VM can't create the back link outside its shares.
fn worktrees(common_dir: &Path) -> Vec<PathBuf> {
    let Ok(common_dir) = common_dir.canonicalize() else {
        return Vec::new();
    };
    let mut worktrees = Vec::new();
    if common_dir.ends_with(".git") {
        worktrees.extend(common_dir.parent().map(Path::to_owned));
    }
    let entries = fs::read_dir(common_dir.join("worktrees"));
    for entry in entries.into_iter().flatten().flatten() {
        let Some(dot_git) = read_small(&entry.path().join("gitdir")) else {
            continue;
        };
        let dot_git = entry.path().join(dot_git.trim());
        if worktree_common_dir(&dot_git).as_ref() == Some(&common_dir) {
            worktrees.extend(dot_git.parent().map(Path::to_owned));
        }
    }
    worktrees.sort();
    worktrees
}

/// The linked worktrees of the repository with the Git directory
/// `common_dir` whose directory doesn't exist. Git keeps their entries until
/// `git worktree prune`. A worktree that a VM created outside of the shares
/// is lost or only exists in that VM.
fn missing_worktrees(common_dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(common_dir.join("worktrees"));
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let dot_git = entry
                .path()
                .join(read_small(&entry.path().join("gitdir"))?.trim());
            (!dot_git.exists()).then(|| dot_git.parent().map(Path::to_owned))?
        })
        .collect()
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
    use std::{env, process};

    /// A directory for one test, removed at the end.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = env::temp_dir().join(format!("agent-vm-test-{name}-{}", process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("the temp dir should be writable");
            Self(path.canonicalize().expect("the new dir should exist"))
        }

        /// Creates the directory `rel` in it.
        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(&path).expect("the temp dir should be writable");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Runs `git` in `dir`, without the user's or the system's config.
    fn git(dir: &Path, args: &[&str]) {
        let status = process::Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(process::Stdio::null())
            .status()
            .expect("git should be installed");
        assert!(status.success(), "git {args:?} should succeed");
    }

    /// A repository in `main` with one commit, and a linked worktree `wt`
    /// next to it.
    fn repo_with_worktree(tmp: &TempDir) -> (PathBuf, PathBuf) {
        let main = tmp.dir("main");
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&main, &["worktree", "add", "-q", "../wt"]);
        (main, tmp.0.join("wt"))
    }

    #[test]
    fn all_worktrees_are_found() {
        let tmp = TempDir::new("worktrees");
        let (main, wt) = repo_with_worktree(&tmp);

        let repo = find_repo(&tmp.dir("wt/src")).expect("the worktree should be found");
        assert_eq!(repo.root, wt);
        assert_eq!(repo.common_dir, Some(main.join(".git")));
        assert_eq!(repo.worktrees, [main.clone(), wt.clone()]);

        let repo = find_repo(&main).expect("the repo should be found");
        assert_eq!(repo.worktrees, [main, wt]);
    }

    #[test]
    fn missing_worktrees_are_found() {
        let tmp = TempDir::new("missing-worktrees");
        let (main, wt) = repo_with_worktree(&tmp);
        assert_eq!(missing_worktrees(&main.join(".git")), Vec::<PathBuf>::new());

        fs::remove_dir_all(&wt).expect("the worktree should be removable");
        assert_eq!(missing_worktrees(&main.join(".git")), [wt]);
    }

    /// The VM can write the worktree entries in the Git directory and
    /// `.git` files in its shares, but no back link outside its shares.
    #[test]
    fn worktrees_must_link_back() {
        let tmp = TempDir::new("link-back");
        let (main, wt) = repo_with_worktree(&tmp);
        // Not shared, and without a `.git` file that links back.
        let victim = tmp.dir("victim");
        fs::write(
            main.join(".git/worktrees/wt/gitdir"),
            format!("{}\n", victim.join(".git").display()),
        )
        .expect("the repo should be writable");

        let repo = find_repo(&main).expect("the repo should be found");
        assert_eq!(repo.worktrees, [main]);

        // `wt` points to the changed entry, which doesn't link back to it.
        let repo = find_repo(&wt).expect("the worktree should be found");
        assert_eq!(repo.common_dir, None);
        assert_eq!(repo.worktrees, Vec::<PathBuf>::new());
    }

    #[test]
    fn project_key_matches_claude_code() {
        let key = |path: &str| project_key(Path::new(path));
        assert_eq!(
            key("/home/user/my.project-1").as_deref(),
            Some("-home-user-my-project-1")
        );
        // Characters outside the BMP are two UTF-16 code units.
        assert_eq!(key("/a\u{1F980}b").as_deref(), Some("-a--b"));
        let max = format!("/{}", "a".repeat(MAX_PROJECT_KEY - 1));
        assert_eq!(key(&max).map(|k| k.len()), Some(MAX_PROJECT_KEY));
        assert_eq!(key(&format!("{max}a")), None);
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
