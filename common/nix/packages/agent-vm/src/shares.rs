//! Which host directories a VM gets, and where.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// A host directory that the guest mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// The directory on the host.
    pub host: PathBuf,
    /// The mount point in the guest. Mostly the same path as on the host.
    pub guest: PathBuf,
    /// Read-write instead of read-only.
    pub writable: bool,
}

impl Share {
    fn same_path(path: PathBuf, writable: bool) -> Self {
        Self {
            host: path.clone(),
            guest: path,
            writable,
        }
    }
}

pub struct Inputs<'a> {
    pub home: &'a Path,
    pub state_home: &'a Path,
    pub cwd: &'a Path,
}

/// Returns all shares, parents before children.
pub fn plan(inputs: &Inputs) -> Result<Vec<Share>> {
    let home = inputs.home;
    let check = |path: &Path| -> Result<PathBuf> {
        let path = path
            .canonicalize()
            .with_context(|| format!("cannot share {}", path.display()))?;
        if !path.is_dir() {
            bail!("cannot share {}: not a directory", path.display());
        }
        Ok(path)
    };

    let mut shares = vec![
        Share {
            host: inputs.state_home.to_owned(),
            guest: home.to_owned(),
            writable: true,
        },
        Share::same_path(check(inputs.cwd)?, true),
    ];

    // Parents first, so that children are mounted on top of them.
    shares.sort_by_key(|s| s.guest.components().count());
    Ok(shares)
}
