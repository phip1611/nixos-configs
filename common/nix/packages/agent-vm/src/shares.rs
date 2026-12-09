//! Which host directories a VM gets, and where.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// Where the host's `~/.cargo/bin` appears in the guest. Must match
/// `guest.nix`.
const HOST_CARGO_BIN: &str = "/run/agent-vm/host-cargo-bin";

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
pub struct Inputs<'a> {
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
pub fn plan(inputs: &Inputs) -> Result<Vec<Share>> {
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

    // The guest's home and the user's directories, writable ones first:
    // `add_unless_covered()` skips read-only ones inside them.
    let mut shares = {
        // Writable: the current project (its Git repository, if any) and
        // --dir-rw.
        let mut writable = vec![check(&project_dir(cwd))?];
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

    // Parents first, so that children are mounted on top of them.
    shares.sort_by_key(|s| s.guest.components().count());
    Ok(shares)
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

/// The current project: the Git repository that contains `cwd`, or `cwd`.
pub fn project_dir(cwd: &Path) -> PathBuf {
    find_repo(cwd).unwrap_or_else(|| cwd.to_owned())
}

/// Finds the Git repository or worktree that contains `dir`. Doesn't run
/// `git`: the repository is untrusted, and its config could run commands.
fn find_repo(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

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
