//! The per-VM "config" share: everything the guest needs to know about the
//! session. Read at boot by `guest-setup.sh`.

use crate::shares::Share;
use anyhow::{Context, Result, bail};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The host user. The guest gets a user with the same name, IDs, and home.
pub(crate) struct User {
    /// The login name.
    pub name: String,
    /// The user ID.
    pub uid: u32,
    /// The primary group ID.
    pub gid: u32,
    /// The home directory, canonicalized.
    pub home: PathBuf,
}

/// What the guest may use on the host, besides its shares.
pub(crate) struct Access {
    /// SSH logins via the host's ssh-agent (`--ssh`).
    pub ssh: bool,
}

/// Writes the config share to `dir` and returns the virtiofs tag of each
/// share.
pub(crate) fn write(
    dir: &Path,
    user: &User,
    hostname: &str,
    project_key: &str,
    shares: &[Share],
    ssh_key: &Path,
    access: &Access,
) -> Result<Vec<String>> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    let home = &user.home;

    // The home-manager generation's dotfiles. Every activation, also via the
    // NixOS module, links the current generation here.
    let hm_files = home
        .join(".local/state/home-manager/gcroots/current-home/home-files")
        .canonicalize()
        .ok()
        .filter(|files| files.is_dir());

    let env = [
        ("AVM_USER", user.name.clone()),
        ("AVM_UID", user.uid.to_string()),
        ("AVM_GID", user.gid.to_string()),
        ("AVM_HOME", path_str(home)?),
        ("AVM_HOSTNAME", hostname.to_owned()),
        ("AVM_PROJECT_KEY", project_key.to_owned()),
        ("AVM_SSH", u8::from(access.ssh).to_string()),
        (
            "AVM_HOST_PROFILE",
            canonical(&format!("/etc/profiles/per-user/{}", user.name)),
        ),
        ("AVM_HOST_SYSTEM", canonical("/run/current-system")),
        (
            "AVM_HM_FILES",
            hm_files
                .map(|p| path_str(&p))
                .transpose()?
                .unwrap_or_default(),
        ),
    ];
    let mut session_env = String::new();
    for (key, value) in env {
        writeln!(session_env, "{key}={}", shell_quote(&value))?;
    }
    fs::write(dir.join("session.env"), session_env)?;

    // One virtiofs tag per share, and the `mounts` file with which the guest
    // setup mounts each tag: one tab-separated line of tag, mode, and path.
    let tags = {
        let mut mounts = String::new();
        let mut tags = Vec::new();
        for (i, share) in shares.iter().enumerate() {
            let tag = format!("s{i}");
            let guest = path_str(&share.guest)?;
            if guest.contains(['\t', '\n']) {
                bail!("cannot share {guest}: tabs and newlines are not supported");
            }
            let mode = if share.writable { "rw" } else { "ro" };
            writeln!(mounts, "{tag}\t{mode}\t{guest}")?;
            tags.push(tag);
        }
        fs::write(dir.join("mounts"), mounts)?;
        tags
    };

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

    // Public keys (for commit signing) and known_hosts. Never private keys.
    let ssh_dir = dir.join("ssh");
    fs::DirBuilder::new().mode(0o700).create(&ssh_dir)?;
    if let Ok(entries) = fs::read_dir(home.join(".ssh")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.ends_with(".pub") || name_str == "known_hosts" {
                fs::copy(entry.path(), ssh_dir.join(&name))?;
            }
        }
    }

    // The agents' settings on the host, imported by `guest-setup.sh`.
    for (src, name) in [
        (".claude/settings.json", "claude-settings.json"),
        (".codex/config.toml", "codex-config.toml"),
    ] {
        let src = home.join(src);
        if src.is_file() {
            fs::copy(&src, dir.join(name))?;
        }
    }

    // Nix behaves as on the host: client settings (e.g. experimental
    // features), and the same nixpkgs for `nixpkgs#...` and `<nixpkgs>`.
    // Settings that only the daemon uses have no effect for an untrusted
    // user.
    for file in NIX_FILES {
        let src = Path::new("/etc/nix").join(file);
        if src.is_file() {
            fs::copy(&src, dir.join(file))?;
        }
    }
    // Environment for the user's sessions, sourced by `/etc/profile`.
    let profile = [
        ("GH_TOKEN", github_token(home)),
        ("NIX_PATH", env::var("NIX_PATH").ok()),
        ("TZ", timezone()),
    ];
    let mut profile_env = String::new();
    for (key, value) in profile {
        if let Some(value) = value {
            writeln!(profile_env, "export {key}={}", shell_quote(value.trim()))?;
        }
    }
    let profile_path = dir.join("profile.env");
    fs::write(&profile_path, profile_env)?;
    // It may contain the GitHub token.
    fs::set_permissions(&profile_path, fs::Permissions::from_mode(0o600))?;
    Ok(tags)
}

/// Files from the host's `/etc/nix` that the guest gets.
const NIX_FILES: &[&str] = &["nix.conf", "registry.json"];

/// The host name of every VM in `known_hosts`.
pub(crate) const SSH_HOST_ALIAS: &str = "agent-vm";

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

/// Resolves `path`, e.g. to its store path. Empty if it doesn't exist.
fn canonical(path: &str) -> String {
    fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Quotes `value` for a POSIX shell.
pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// The host's time zone name, e.g. `Europe/Berlin`.
fn timezone() -> Option<String> {
    let target = fs::read_link("/etc/localtime").ok()?;
    let target = target.to_str()?;
    let (_, name) = target.split_once("zoneinfo/")?;
    Some(name.to_owned())
}

/// The token for `gh` and Git over HTTPS in the guest: a dedicated one from
/// `~/.config/agent-vm/gh-token`, or else the one of the host's `gh` login.
fn github_token(home: &Path) -> Option<String> {
    if let Ok(token) = fs::read_to_string(home.join(".config/agent-vm/gh-token")) {
        return Some(token);
    }
    let output = Command::new("gh").args(["auth", "token"]).output().ok()?;
    let token = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !token.trim().is_empty()).then_some(token)
}
