//! The per-VM "config" share: everything the guest needs to know about the
//! session. Read at boot by `guest-setup.sh`.

use anyhow::{Context, Result, bail};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The host user. The guest gets a user with the same name, IDs, and home.
pub struct User {
    /// The login name.
    pub name: String,
    /// The user ID.
    pub uid: u32,
    /// The primary group ID.
    pub gid: u32,
    /// The home directory, canonicalized.
    pub home: PathBuf,
}

/// Writes the config share to `dir`.
pub fn write(dir: &Path, user: &User, ssh_key: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;

    let env = [
        ("AVM_USER", user.name.clone()),
        ("AVM_UID", user.uid.to_string()),
        ("AVM_GID", user.gid.to_string()),
        ("AVM_HOME", path_str(&user.home)?),
    ];
    let mut session_env = String::new();
    for (key, value) in env {
        writeln!(session_env, "{key}={}", shell_quote(&value))?;
    }
    fs::write(dir.join("session.env"), session_env)?;

    // Keys for the connection from the host to the VM's sshd. The host
    // generates the guest's host key too, as the guest has no persistent
    // one, and ssh can keep its strict host key check.
    keygen(ssh_key)?;
    fs::copy(ssh_key.with_extension("pub"), dir.join("authorized_keys"))?;
    let host_key = dir.join("ssh_host_ed25519_key");
    keygen(&host_key)?;
    let host_pub = fs::read_to_string(host_key.with_extension("pub"))?;
    fs::write(
        ssh_key.with_file_name("known_hosts"),
        format!("{SSH_HOST_ALIAS} {host_pub}"),
    )?;

    Ok(())
}

/// The host name of every VM in `known_hosts`.
pub const SSH_HOST_ALIAS: &str = "agent-vm";

/// Generates an ed25519 key pair without passphrase at `path` and
/// `path.pub`.
fn keygen(path: &Path) -> Result<()> {
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", SSH_HOST_ALIAS, "-f"])
        .arg(path)
        .status()
        .context("cannot run ssh-keygen")?;
    if !status.success() {
        bail!("ssh-keygen failed");
    }
    Ok(())
}

fn path_str(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("path is not UTF-8: {}", path.display()))
}

/// Quotes `value` for a POSIX shell.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}
