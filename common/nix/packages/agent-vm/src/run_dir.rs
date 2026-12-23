//! A VM's run dir, and the leftovers of VMs whose agent-vm couldn't clean
//! up.

use crate::journal;
use std::fs::{self, File};
use std::io;
use std::ops::Deref;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// A file in a run dir that keeps it for its logs, see `--debug`.
const KEEP: &str = "keep";

/// A VM's run dir, with its sockets, logs, and SSH keys. Removed when
/// dropped, i.e., also after errors and panics, unless kept for `--debug`.
pub(crate) struct RunDir {
    path: PathBuf,
    keep: bool,
}

impl RunDir {
    /// Creates the run dir of the VM `name` in `parent`. First removes the
    /// run dirs in `parent` that VMs left behind, e.g. after SIGKILL, unless
    /// they were kept.
    pub(crate) fn create(parent: &Path, name: &str, keep: bool) -> io::Result<Self> {
        for path in leftovers(parent, "") {
            if !path.join(KEEP).exists() && fs::remove_dir_all(&path).is_ok() {
                journal::log(name, &format!("removed the leftover {}", path.display()));
            }
        }
        let path = parent.join(name);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        if keep {
            File::create(path.join(KEEP))?;
        }
        Ok(Self { path, keep })
    }
}

impl Deref for RunDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        if self.keep {
            eprintln!("agent-vm: logs in {}", self.path.display());
        } else {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// The entries `<VM name><suffix>` in `dir` whose agent-vm ended. A VM's
/// name ends with the PID of its agent-vm, see `host::main()`. A reused PID
/// only keeps a leftover until a later start.
pub(crate) fn leftovers(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir);
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(suffix))
                .and_then(|name| name.rsplit_once('-'))
                .and_then(|(_, pid)| pid.parse::<u32>().ok())
                .is_some_and(|pid| !Path::new("/proc").join(pid.to_string()).exists())
        })
        .map(|entry| entry.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, process};

    /// A directory for one test, removed at the end.
    fn test_dir(name: &str) -> PathBuf {
        let path = env::temp_dir().join(format!("agent-vm-test-{name}-{}", process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the temp dir should be writable");
        path
    }

    /// Sorted file names in `dir`.
    fn list(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .expect("the test dir should exist")
            .map(|e| e.expect("the entry should be readable").file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Only names that end with `suffix` and the PID of an ended process.
    #[test]
    fn leftovers_are_found() {
        let dir = test_dir("leftovers");
        let alive = format!("proj-{}.img", process::id());
        // PID 0 never belongs to a process in /proc.
        for name in ["proj-0.img", &alive, "no-pid.img", "proj-0"] {
            File::create(dir.join(name)).expect("the test dir should be writable");
        }
        assert_eq!(leftovers(&dir, ".img"), [dir.join("proj-0.img")]);
        fs::remove_dir_all(&dir).expect("the test dir should be removable");
    }

    /// Kept run dirs stay, and the new one is removed when dropped.
    #[test]
    fn run_dirs_are_removed() {
        let parent = test_dir("run-dirs");
        for name in ["ended-0", "kept-0"] {
            fs::create_dir(parent.join(name)).expect("the test dir should be writable");
        }
        File::create(parent.join("kept-0").join(KEEP)).expect("the test dir should be writable");

        let run_dir =
            RunDir::create(&parent, "proj-1", false).expect("the run dir should be created");
        assert_eq!(list(&parent), ["kept-0", "proj-1"]);
        drop(run_dir);
        assert_eq!(list(&parent), ["kept-0"]);
        fs::remove_dir_all(&parent).expect("the test dir should be removable");
    }
}
