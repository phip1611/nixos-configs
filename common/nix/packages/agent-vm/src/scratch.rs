//! The guest's scratch disk.

use crate::{journal, run_dir};
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use tokio::process::Command;

/// Upper limit of the guest's scratch disk. The file is sparse, so it only
/// takes the space that the guest uses.
const SIZE: u64 = 256 << 30;
/// The end of a scratch disk's file name, after the VM's name.
const SUFFIX: &str = "-scratch.img";

/// Creates the scratch disk for large files that don't need to last, e.g.
/// Docker's images, which can be gigabytes: a sparse file on the host's
/// disk instead of the guest's RAM.
///
/// The file is deleted right after formatting, while it is open. Deleting
/// only removes its name: the open file stays usable, and the kernel frees
/// its space once the last file descriptor is closed. These are the one in
/// `Session` and Cloud Hypervisor's, which opens the file via
/// `/proc/<pid>/fd/<fd>`. The kernel closes them whenever a process exits,
/// so the space also comes back after a crash or SIGKILL. Only if agent-vm
/// dies during the formatting, the file stays: the next start removes it.
pub(crate) async fn create(dir: &Path, name: &str) -> Result<File> {
    for path in run_dir::leftovers(dir, SUFFIX) {
        if fs::remove_file(&path).is_ok() {
            journal::log(name, &format!("removed the leftover {}", path.display()));
        }
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let path = dir.join(format!("{name}{SUFFIX}"));
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    let result = format(&file, &path).await;
    fs::remove_file(&path)?;
    result?;
    Ok(file)
}

/// Formats the scratch disk as ext4 without a journal: the disk is new at
/// each start and gone after a crash, so there is nothing to recover. With a
/// journal, mkfs would write 1 GiB at each start.
async fn format(file: &File, path: &Path) -> Result<()> {
    file.set_len(SIZE)?;
    let status = Command::new("mkfs.ext4")
        .args(["-q", "-O", "^has_journal"])
        .arg(path)
        .status()
        .await
        .context("cannot start mkfs.ext4")?;
    if !status.success() {
        bail!("mkfs.ext4 failed for the scratch disk: {status}");
    }
    Ok(())
}
