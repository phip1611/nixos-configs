//! Host side of Cloud Hypervisor's hybrid vsock.
//!
//! The host connects to the VM's vsock Unix socket and sends
//! `CONNECT <port>\n`. Cloud Hypervisor answers `OK <port>\n` once the guest
//! accepted the connection. Guest-initiated connections to port `P` arrive
//! at the Unix socket `<socket>_<P>` on the host.

use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(1);

/// Path of the host socket for guest connections to `port`.
pub fn listener_path(vsock: &Path, port: u32) -> PathBuf {
    let mut path = vsock.as_os_str().to_owned();
    path.push(format!("_{port}"));
    path.into()
}

/// Connects to `port` in the guest.
pub fn connect(vsock: &Path, port: u32) -> Result<UnixStream> {
    let mut stream = UnixStream::connect(vsock)?;
    // Cloud Hypervisor may hold back the reply while the guest boots. The
    // caller must stay responsive, e.g. to its boot timeout.
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.write_all(format!("CONNECT {port}\n").as_bytes())?;
    // Read byte by byte so that no payload after the reply is consumed.
    let mut reply = Vec::new();
    let mut byte = [0u8];
    while byte[0] != b'\n' {
        if stream.read(&mut byte)? == 0 {
            bail!("guest port {port} not ready");
        }
        reply.push(byte[0]);
    }
    if !reply.starts_with(b"OK ") {
        bail!(
            "unexpected vsock reply: {}",
            String::from_utf8_lossy(&reply)
        );
    }
    stream.set_read_timeout(None)?;
    Ok(stream)
}

/// `agent-vm __vsock-connect <socket> <port>`: the SSH `ProxyCommand` for a
/// VM.
///
/// ssh can't do Cloud Hypervisor's `CONNECT` handshake itself. So instead of
/// opening a TCP connection, it starts this command and talks to it through
/// stdin and stdout. After the handshake, the command only copies bytes:
/// stdin to the guest in a second thread, and the guest to stdout in the
/// main thread.
///
/// The process ends when the main thread's direction ends: sshd in the guest
/// closed the connection, or ssh closed stdout. The second thread is not
/// joined, as it may block in `read()` on stdin, which can't be interrupted.
/// The process exit ends it, and nothing is lost, as the connection is closed
/// already. If ssh closes stdin first, the thread half-closes the connection:
/// sshd sees the end of its input, and its replies still reach ssh.
pub fn connect_main(args: &[OsString]) -> Result<ExitCode> {
    let [socket, port] = args else {
        bail!("usage: __vsock-connect <socket> <port>");
    };
    let port = port
        .to_str()
        .and_then(|p| p.parse().ok())
        .context("invalid port")?;
    let mut from_guest = connect(Path::new(socket), port)?;
    // A second handle to the same connection, for the other direction.
    let mut to_guest = from_guest.try_clone()?;
    thread::spawn(move || {
        // An error ends only this direction. If the connection broke, the
        // main thread notices it, too.
        let _ = copy(&mut io::stdin().lock(), &mut to_guest);
        let _ = to_guest.shutdown(std::net::Shutdown::Write);
    });
    copy(&mut from_guest, &mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

/// Like `io::copy()`, but flushes after each write and never uses
/// `splice()`.
///
/// stdout is line-buffered, but SSH's protocol is binary: without the flush,
/// data could wait in the buffer. In a test, ssh stopped reading after the
/// first 4 bytes of the handshake when `io::copy()` used `splice()` here. The
/// cause is unknown, and a plain read/write loop works.
fn copy(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n])?;
        to.flush()?;
    }
}
