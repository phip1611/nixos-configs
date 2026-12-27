//! ssh-agent proxy for the VM.
//!
//! The VM may list keys, request Git signatures (commits and tags), and log
//! in as `git`, e.g. for `git push` via SSH. Logins as other users and other
//! signatures need `--ssh-hosts`. Everything else, e.g. adding or removing
//! keys, is refused. Each signature request is logged to
//! the user's journal. The private key never leaves the host's agent.
//!
//! Protocol: <https://datatracker.ietf.org/doc/html/draft-miller-ssh-agent>

use crate::journal;
use anyhow::{Result, bail};
use std::path::Path;
use std::{fs, io};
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
/// The namespace of Git's SSH signatures (`ssh-keygen -Y sign -n git`).
const GIT_NAMESPACE: &[u8] = b"git";
/// The user of Git forges' SSH logins, e.g. `git@github.com`.
const GIT_USER: &[u8] = b"git";
/// Messages are small. This limits memory use for malicious input.
const MAX_MESSAGE: usize = 256 * 1024;

/// Serves one connection from the guest: forwards allowed requests to the
/// host's agent at `upstream`, and logs each signature request. Without
/// `allow_all`, only Git signatures and logins as `git` are allowed.
pub(crate) async fn handle(
    vm: String,
    mut guest: UnixStream,
    upstream: &Path,
    known_hosts: &Path,
    allow_all: bool,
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
                let purpose = Purpose::of(&msg[1..]);
                let allowed = allow_all || purpose.is_git();
                let description = purpose.describe(host_key.as_deref(), known_hosts);
                journal::log(
                    &vm,
                    &if allowed {
                        format!("ssh-agent signature: {description}")
                    } else {
                        format!("ssh-agent refused: {description} (needs --ssh-hosts)")
                    },
                );
                allowed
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
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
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

/// What a sign request is for.
#[derive(Debug, PartialEq)]
enum Purpose<'a> {
    /// An `SSHSIG` signature of Git, e.g. for a commit or a tag.
    GitSignature,
    /// An `SSHSIG` signature in another namespace.
    OtherSignature {
        namespace: &'a [u8],
    },
    /// A login to an SSH server.
    Login {
        user: &'a [u8],
    },
    Unknown,
    Malformed,
}

impl<'a> Purpose<'a> {
    /// Git signatures and logins to Git forges.
    fn is_git(&self) -> bool {
        match self {
            Self::GitSignature => true,
            Self::Login { user } => *user == GIT_USER,
            _ => false,
        }
    }

    /// Classifies the body of a sign request.
    fn of(body: &'a [u8]) -> Self {
        let mut r = Reader(body);
        let _key = r.string();
        let Some(data) = r.string() else {
            return Self::Malformed;
        };
        // https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.sshsig
        // The magic preamble keeps these signatures apart from all others,
        // e.g. a Git signature can't be used for a login.
        if let Some(rest) = data.strip_prefix(b"SSHSIG") {
            return match Reader(rest).string() {
                Some(GIT_NAMESPACE) => Self::GitSignature,
                Some(namespace) => Self::OtherSignature { namespace },
                None => Self::Malformed,
            };
        }
        // RFC 4252, section 7: the data of a publickey login.
        let mut r = Reader(data);
        let _session_id = r.string();
        if r.byte() != Some(SSH_MSG_USERAUTH_REQUEST) {
            return Self::Unknown;
        }
        Self::Login {
            user: r.string().unwrap_or_default(),
        }
    }

    /// Describes the purpose for the log. `host_key` is the key of the last
    /// session-bind, which tells the host of a login.
    fn describe(&self, host_key: Option<&[u8]>, known_hosts: &Path) -> String {
        match self {
            Self::GitSignature => "Git signature".into(),
            Self::OtherSignature { namespace } => format!(
                "signature (namespace {})",
                String::from_utf8_lossy(namespace)
            ),
            Self::Login { user } => {
                let host = host_key
                    .and_then(|key| host_name(key, known_hosts))
                    .unwrap_or_else(|| "unknown host".into());
                format!("SSH login as {} to {host}", String::from_utf8_lossy(user))
            }
            Self::Unknown => "unknown data".into(),
            Self::Malformed => "malformed request".into(),
        }
    }
}

/// Looks up the host names for a host key in `known_hosts`.
fn host_name(key: &[u8], known_hosts: &Path) -> Option<String> {
    let key = base64(key);
    let content = fs::read_to_string(known_hosts).ok()?;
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

    /// Appends `s` as an SSH string.
    fn put_string(out: &mut Vec<u8>, s: &[u8]) {
        out.extend_from_slice(&(s.len() as u32).to_be_bytes());
        out.extend_from_slice(s);
    }

    /// The body of a sign request for `data`, with a dummy key.
    fn sign_request(data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        put_string(&mut body, b"key");
        put_string(&mut body, data);
        body
    }

    fn sshsig(namespace: &[u8]) -> Vec<u8> {
        let mut data = b"SSHSIG".to_vec();
        put_string(&mut data, namespace);
        put_string(&mut data, b"");
        put_string(&mut data, b"sha512");
        put_string(&mut data, b"hash");
        data
    }

    #[test]
    fn git_signature_is_recognized() {
        let body = sign_request(&sshsig(b"git"));
        assert_eq!(Purpose::of(&body), Purpose::GitSignature);
    }

    #[test]
    fn other_namespace_is_not_git() {
        let body = sign_request(&sshsig(b"file"));
        assert_eq!(
            Purpose::of(&body),
            Purpose::OtherSignature { namespace: b"file" }
        );
        // A namespace that only starts with "git".
        let body = sign_request(&sshsig(b"github"));
        assert_ne!(Purpose::of(&body), Purpose::GitSignature);
    }

    #[test]
    fn login_is_recognized() {
        let mut data = Vec::new();
        put_string(&mut data, b"session id");
        data.push(SSH_MSG_USERAUTH_REQUEST);
        put_string(&mut data, b"git");
        put_string(&mut data, b"ssh-connection");
        let body = sign_request(&data);
        assert_eq!(Purpose::of(&body), Purpose::Login { user: b"git" });
    }

    #[test]
    fn only_git_is_allowed_by_default() {
        assert!(Purpose::GitSignature.is_git());
        assert!(Purpose::Login { user: b"git" }.is_git());
        assert!(!Purpose::Login { user: b"root" }.is_git());
        assert!(!Purpose::Login { user: b"gitx" }.is_git());
        assert!(!Purpose::OtherSignature { namespace: b"file" }.is_git());
        assert!(!Purpose::Unknown.is_git());
    }

    #[test]
    fn broken_requests_are_not_git() {
        assert_eq!(Purpose::of(b""), Purpose::Malformed);
        assert_eq!(Purpose::of(&sign_request(b"SSHSIG")), Purpose::Malformed);
        assert_eq!(Purpose::of(&sign_request(b"anything")), Purpose::Unknown);
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
