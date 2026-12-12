//! ssh-agent proxy for the VM.
//!
//! The VM may list keys and request signatures. Everything else, e.g.
//! adding or removing keys, is refused. Each signature is logged to the
//! user's journal. The private key never leaves the host's agent.
//!
//! Protocol: <https://datatracker.ietf.org/doc/html/draft-miller-ssh-agent>

use crate::journal;
use anyhow::{Result, bail};
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const SSH_AGENT_FAILURE: u8 = 5;
const SSH_AGENTC_REQUEST_IDENTITIES: u8 = 11;
const SSH_AGENTC_SIGN_REQUEST: u8 = 13;
const SSH_AGENTC_EXTENSION: u8 = 27;
const SSH_MSG_USERAUTH_REQUEST: u8 = 50;
/// Sent by OpenSSH before it signs a login. Tells which host the login is
/// for.
const SESSION_BIND: &[u8] = b"session-bind@openssh.com";
/// Messages are small. This limits memory use for malicious input.
const MAX_MESSAGE: usize = 256 * 1024;

/// Serves one connection from the guest: forwards allowed requests to the
/// host's agent at `upstream`, and logs each signature.
pub async fn handle(
    vm: String,
    mut guest: UnixStream,
    upstream: &Path,
    known_hosts: &Path,
) -> Result<()> {
    let mut agent = UnixStream::connect(upstream).await?;
    // The host key of the last session-bind on this connection.
    let mut host_key: Option<Vec<u8>> = None;
    loop {
        let Some(msg) = read_message(&mut guest).await? else {
            return Ok(());
        };
        let allowed = match msg.first() {
            Some(&SSH_AGENTC_REQUEST_IDENTITIES) => true,
            Some(&SSH_AGENTC_SIGN_REQUEST) => {
                let purpose = describe_signature(&msg[1..], host_key.as_deref(), known_hosts);
                journal::log(&vm, &format!("ssh-agent signature: {purpose}"));
                true
            }
            Some(&SSH_AGENTC_EXTENSION) => {
                let mut r = Reader(&msg[1..]);
                let name = r.string();
                if name == Some(SESSION_BIND) {
                    host_key = r.string().map(<[u8]>::to_vec);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if allowed {
            write_message(&mut agent, &msg).await?;
            let Some(reply) = read_message(&mut agent).await? else {
                bail!("ssh-agent closed the connection");
            };
            write_message(&mut guest, &reply).await?;
        } else {
            write_message(&mut guest, &[SSH_AGENT_FAILURE]).await?;
        }
    }
}

/// Reads one length-prefixed message, or `None` at the end of the stream.
async fn read_message(stream: &mut UnixStream) -> Result<Option<Vec<u8>>> {
    let len = match stream.read_u32().await {
        Ok(len) => len as usize,
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if len == 0 || len > MAX_MESSAGE {
        bail!("invalid ssh-agent message length {len}");
    }
    let mut msg = vec![0; len];
    stream.read_exact(&mut msg).await?;
    Ok(Some(msg))
}

async fn write_message(stream: &mut UnixStream, msg: &[u8]) -> Result<()> {
    stream.write_u32(msg.len() as u32).await?;
    stream.write_all(msg).await?;
    Ok(())
}

/// Describes what a sign request is for, for the log.
fn describe_signature(body: &[u8], host_key: Option<&[u8]>, known_hosts: &Path) -> String {
    let mut r = Reader(body);
    let _key = r.string();
    let Some(data) = r.string() else {
        return "malformed request".into();
    };
    // https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.sshsig
    if let Some(rest) = data.strip_prefix(b"SSHSIG") {
        let namespace = Reader(rest).string().unwrap_or_default();
        return format!(
            "signature (namespace {})",
            String::from_utf8_lossy(namespace)
        );
    }
    // RFC 4252, section 7: the data of a publickey login.
    let mut r = Reader(data);
    let _session_id = r.string();
    if r.byte() != Some(SSH_MSG_USERAUTH_REQUEST) {
        return "unknown data".into();
    }
    let user = String::from_utf8_lossy(r.string().unwrap_or_default()).into_owned();
    let host = match host_key {
        Some(key) => host_name(key, known_hosts).unwrap_or_else(|| "unknown host".into()),
        None => "unknown host".into(),
    };
    format!("SSH login as {user} to {host}")
}

/// Looks up the host names for a host key in `known_hosts`.
fn host_name(key: &[u8], known_hosts: &Path) -> Option<String> {
    let key = base64(key);
    let content = std::fs::read_to_string(known_hosts).ok()?;
    content.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let hosts = fields.next()?;
        let _type = fields.next()?;
        (fields.next()? == key).then(|| hosts.to_owned())
    })
}

/// Reads SSH wire format.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }

    /// Reads a length-prefixed string.
    fn string(&mut self) -> Option<&'a [u8]> {
        let len = u32::from_be_bytes(self.0.get(..4)?.try_into().ok()?) as usize;
        let s = self.0.get(4..4 + len)?;
        self.0 = &self.0[4 + len..];
        Some(s)
    }
}

/// Standard base64 with padding (RFC 4648), as in `known_hosts`.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from_be_bytes([0, b[0], b[1], b[2]]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
