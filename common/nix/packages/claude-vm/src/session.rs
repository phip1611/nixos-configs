//! The per-VM "config" share: everything the guest needs to know about the
//! session. Read at boot by `guest-setup.sh`.

use anyhow::{Context, Result};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
}

/// Writes the config share to `dir`.
pub fn write(dir: &Path, user: &User) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    let env = [
        ("CVM_USER", user.name.clone()),
        ("CVM_UID", user.uid.to_string()),
        ("CVM_GID", user.gid.to_string()),
        ("CVM_HOME", path_str(&user.home)?),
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
