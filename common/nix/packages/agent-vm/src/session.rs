//! The per-VM "config" share: everything the guest needs to know about the
//! session. Read at boot by `guest-setup.sh`.

use anyhow::{Context, Result};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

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
pub fn write(dir: &Path, user: &User) -> Result<()> {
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
    Ok(())
}

fn path_str(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("path is not UTF-8: {}", path.display()))
}

/// Quotes `value` for a POSIX shell.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}
