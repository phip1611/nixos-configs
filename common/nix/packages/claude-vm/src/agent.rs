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
/// Sent by OpenSSH before it signs a login. Tells which host the login is
/// for.
const SESSION_BIND: &[u8] = b"session-bind@openssh.com";
/// Messages are small. This limits memory use for malicious input.
const MAX_MESSAGE: usize = 256 * 1024;

/// Serves one connection from the guest: forwards allowed requests to the
/// host's agent at `upstream`, and logs each signature.
pub async fn handle(vm: String, mut guest: UnixStream, upstream: &Path) -> Result<()> {
    let mut agent = UnixStream::connect(upstream).await?;
    loop {
        let Some(msg) = read_message(&mut guest).await? else {
            return Ok(());
        };
        let allowed = match msg.first() {
            Some(&SSH_AGENTC_REQUEST_IDENTITIES) => true,
            Some(&SSH_AGENTC_SIGN_REQUEST) => {
                journal::log(&vm, "ssh-agent signature");
                true
            }
            Some(&SSH_AGENTC_EXTENSION) => Reader(&msg[1..]).string() == Some(SESSION_BIND),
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

/// Reads SSH wire format.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    /// Reads a length-prefixed string.
    fn string(&mut self) -> Option<&'a [u8]> {
        let len = u32::from_be_bytes(self.0.get(..4)?.try_into().ok()?) as usize;
        let s = self.0.get(4..4 + len)?;
        self.0 = &self.0[4 + len..];
        Some(s)
    }
}
