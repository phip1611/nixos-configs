//! Host side of Cloud Hypervisor's hybrid vsock, which it adopted from
//! Firecracker.
//!
//! The host connects to the VM's vsock Unix socket and sends
//! `CONNECT <port>\n`. Once the guest accepted the connection, Cloud
//! Hypervisor answers `OK <host port>\n`, with a port that it assigns to the
//! host end. This handshake isn't part of vsock itself, but of exposing it as
//! a Unix socket. Guest-initiated connections to port `P` arrive at the Unix
//! socket `<socket>_<P>` on the host.
//!
//! Protocol: <https://github.com/firecracker-microvm/firecracker/blob/main/docs/vsock.md>

use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::mem;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(1);

/// Path of the host socket for guest connections to `port`.
pub(crate) fn listener_path(vsock: &Path, port: u32) -> PathBuf {
    let mut path = vsock.as_os_str().to_owned();
    path.push(format!("_{port}"));
    path.into()
}

/// Connects to `port` in the guest.
pub(crate) fn connect(vsock: &Path, port: u32) -> Result<UnixStream> {
    let mut stream = UnixStream::connect(vsock)?;
    // Cloud Hypervisor may hold back the reply while the guest boots. The
    // caller must stay responsive, e.g. to its boot timeout.
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    // The hybrid vsock handshake, see the module docs.
    let request = format!("CONNECT {port}\n");
    stream.write_all(request.as_bytes())?;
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
/// VM, with `ProxyUseFdpass`.
///
/// ssh can't do the hybrid vsock handshake (`CONNECT`) itself. This command
/// does it, passes the connected socket to ssh over stdout, and exits. ssh then
/// uses the socket directly, so no process copies the data in between.
pub(crate) fn connect_main(args: &[OsString]) -> Result<ExitCode> {
    let [socket, port] = args else {
        bail!("usage: __vsock-connect <socket> <port>");
    };
    let port = port
        .to_str()
        .and_then(|p| p.parse().ok())
        .context("invalid port")?;
    let stream = connect(Path::new(socket), port)?;
    send_fd(io::stdout().as_fd(), stream.as_fd()).context("cannot pass the socket to ssh")?;
    Ok(ExitCode::SUCCESS)
}

/// Sends `fd` over the Unix socket `via` (SCM_RIGHTS), as ssh's
/// `ProxyUseFdpass` expects it: with exactly one byte of data.
fn send_fd(via: BorrowedFd, fd: BorrowedFd) -> io::Result<()> {
    let mut byte = [0u8];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: byte.len(),
    };
    let mut control: Control = [0; _];
    let msg = fd_msg(&mut iov, &mut control, fd.as_raw_fd());
    // SAFETY: `msg` points to `iov` and `control`, which are still alive.
    let sent = unsafe { libc::sendmsg(via.as_raw_fd(), &msg, 0) };
    match sent {
        1 => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("short write")),
    }
}

/// Buffer for one control message with one fd.
type Control = [u64; 4];

const FD_LEN: u32 = size_of::<RawFd>() as u32;

// The first header is at the start of `control`.
const _: () = assert!(align_of::<Control>() >= align_of::<libc::cmsghdr>());
// SAFETY: `CMSG_SPACE` only computes a size.
const _: () = assert!(size_of::<Control>() >= unsafe { libc::CMSG_SPACE(FD_LEN) } as usize);

/// Builds a message with the data in `iov` and `fd` as its only control
/// message, written to `control`.
///
/// The message points to `iov` and `control`, so it must not outlive them.
/// This is separate from [`send_fd`] so that Miri can check it: Miri can't
/// run `sendmsg()`.
fn fd_msg(iov: &mut libc::iovec, control: &mut Control, fd: RawFd) -> libc::msghdr {
    // SAFETY: An all-zero `msghdr` is valid: null pointers and zero
    // lengths. `control` has room for `CMSG_SPACE` of one fd, see above, so
    // `CMSG_FIRSTHDR` returns an aligned header in `control` with room for
    // the fd.
    unsafe {
        let mut msg: libc::msghdr = mem::zeroed();
        msg.msg_iov = iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(FD_LEN) as _;
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(FD_LEN) as _;
        libc::CMSG_DATA(cmsg).cast::<RawFd>().write_unaligned(fd);
        msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{FromRawFd, OwnedFd};

    /// Receives one fd like ssh does: one byte of data and one control
    /// message with the fd.
    fn recv_fd(via: &UnixStream) -> OwnedFd {
        let mut byte = [0u8];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: byte.len(),
        };
        let mut control: Control = [0; _];
        // A message for sending one fd has room to receive one.
        let mut msg = fd_msg(&mut iov, &mut control, -1);
        // SAFETY: `msg` points to `iov` and `control`, which are still
        // alive. The kernel only writes a header that fits into `control`.
        unsafe {
            assert_eq!(libc::recvmsg(via.as_raw_fd(), &mut msg, 0), 1);
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            assert!(!cmsg.is_null(), "a control message should arrive");
            assert_eq!((*cmsg).cmsg_type, libc::SCM_RIGHTS);
            let fd = libc::CMSG_DATA(cmsg).cast::<RawFd>().read_unaligned();
            OwnedFd::from_raw_fd(fd)
        }
    }

    /// Runs in Miri, which checks the pointer handling in `fd_msg()`.
    #[test]
    fn fd_msg_holds_one_fd() {
        let mut byte = [0u8];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: byte.len(),
        };
        let mut control: Control = [0; _];
        let msg = fd_msg(&mut iov, &mut control, 42);
        assert_eq!(msg.msg_iovlen, 1);
        // SAFETY: `msg` points to `iov` and `control`, which are still alive.
        unsafe {
            assert_eq!((*msg.msg_iov).iov_len, 1);
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            assert!(!cmsg.is_null(), "the message should have a header");
            assert_eq!((*cmsg).cmsg_level, libc::SOL_SOCKET);
            assert_eq!((*cmsg).cmsg_type, libc::SCM_RIGHTS);
            assert_eq!((*cmsg).cmsg_len as u32, libc::CMSG_LEN(FD_LEN));
            let fd = libc::CMSG_DATA(cmsg).cast::<RawFd>().read_unaligned();
            assert_eq!(fd, 42);
            assert!(libc::CMSG_NXTHDR(&msg, cmsg).is_null());
        }
    }

    /// The receiver gets a working duplicate of the fd.
    #[test]
    #[cfg_attr(miri, ignore = "Miri can't run sendmsg()")]
    fn send_fd_passes_a_working_fd() {
        let (proxy, ssh) = UnixStream::pair().expect("socket pairs should be available");
        let (mut guest, sent) = UnixStream::pair().expect("socket pairs should be available");
        send_fd(proxy.as_fd(), sent.as_fd()).expect("the receiver should be connected");
        // Like the ProxyCommand, which exits after sending.
        drop((proxy, sent));

        let mut received = UnixStream::from(recv_fd(&ssh));
        received
            .write_all(b"ping")
            .expect("the peer should be connected");
        let mut buf = [0; 4];
        guest.read_exact(&mut buf).expect("the data should arrive");
        assert_eq!(&buf, b"ping");
    }
}
