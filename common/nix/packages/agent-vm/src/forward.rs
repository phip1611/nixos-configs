//! TCP port forwarding between host and guest over vsock.
//!
//! `--port` makes a host service on the host's loopback reachable on the
//! guest's loopback. `--publish` makes a guest service reachable on the
//! host's loopback. Both use vsock instead of passt: passt delivers to the
//! guest's interface address, so services that only listen on the guest's
//! `127.0.0.1` would be unreachable. The guest side is `socat`, see
//! `agent-vm-port@` in `guest.nix`.

use crate::{journal, ports, vsock};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

/// One forwarded TCP port.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Forward {
    /// The port of the service: on the host for `--port`, in the guest for
    /// `--publish`.
    pub service: u16,
    /// Where the service appears: in the guest for `--port`, on the host for
    /// `--publish`.
    pub listen: u16,
}

/// `PORT[:LISTEN_PORT]`, for clap.
impl FromStr for Forward {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parse = |p: &str| match p.parse() {
            Ok(0) | Err(_) => Err(format!("invalid port: {p}")),
            Ok(port) => Ok(port),
        };
        let (service, listen) = match s.split_once(':') {
            Some((service, listen)) => (parse(service)?, parse(listen)?),
            None => (parse(s)?, parse(s)?),
        };
        Ok(Self { service, listen })
    }
}

/// The guest ports of `--port` (`into`) and `--publish` (`out`) must be
/// distinct: the guest listens on the former and connects to the latter.
pub fn check(into: &[Forward], out: &[Forward]) -> Result<()> {
    let mut guest_ports: Vec<_> = into
        .iter()
        .map(|f| f.listen)
        .chain(out.iter().map(|f| f.service))
        .collect();
    guest_ports.sort_unstable();
    if let Some(port) = guest_ports.windows(2).find(|w| w[0] == w[1]) {
        bail!("guest port {} is used twice", port[0]);
    }
    Ok(())
}

/// Serves `--port`: the guest connects to vsock, and we connect to the
/// host's service. Errors go to the journal.
pub fn serve_into_guest(name: &str, vsock_path: &Path, forward: Forward) -> Result<()> {
    let listener = UnixListener::bind(vsock::listener_path(
        vsock_path,
        ports::FORWARD_INTO_GUEST + u32::from(forward.listen),
    ))?;
    let name = name.to_owned();
    tokio::spawn(async move {
        while let Ok((mut guest, _)) = listener.accept().await {
            let name = name.clone();
            tokio::spawn(async move {
                let result = async {
                    let mut host = connect_loopback(forward.service).await?;
                    copy_bidirectional(&mut guest, &mut host).await?;
                    anyhow::Ok(())
                };
                if let Err(e) = result.await {
                    journal::log(&name, &format!("--port {}: {e:#}", forward.service));
                }
            });
        }
    });
    Ok(())
}

/// Serves `--publish`: binds the host port right away, so that a port in
/// use fails the start. Each connection goes to the guest via vsock. Errors
/// go to the journal.
pub async fn serve_out_of_guest(name: &str, vsock_path: &Path, forward: Forward) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", forward.listen))
        .await
        .with_context(|| format!("cannot listen on host port {}", forward.listen))?;
    let name = name.to_owned();
    let vsock_path: PathBuf = vsock_path.to_owned();
    tokio::spawn(async move {
        while let Ok((mut host, _)) = listener.accept().await {
            let (name, vsock_path) = (name.clone(), vsock_path.clone());
            tokio::spawn(async move {
                let result = async {
                    let port = ports::FORWARD_OUT_OF_GUEST + u32::from(forward.service);
                    // The handshake blocks, see `vsock::connect()`.
                    let guest = tokio::task::spawn_blocking(move || {
                        let stream = vsock::connect(&vsock_path, port)?;
                        stream.set_nonblocking(true)?;
                        anyhow::Ok(stream)
                    })
                    .await??;
                    let mut guest = UnixStream::from_std(guest)?;
                    copy_bidirectional(&mut host, &mut guest).await?;
                    anyhow::Ok(())
                };
                if let Err(e) = result.await {
                    journal::log(&name, &format!("--publish {}: {e:#}", forward.service));
                }
            });
        }
    });
    Ok(())
}

/// Connects to a service on the host's loopback, IPv4 first.
async fn connect_loopback(port: u16) -> Result<TcpStream> {
    match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(stream) => Ok(stream),
        Err(_) => TcpStream::connect(("::1", port))
            .await
            .with_context(|| format!("nothing listens on host port {port}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_port_by_default() {
        let f: Forward = "5432".parse().expect("a plain port should parse");
        assert_eq!(
            f,
            Forward {
                service: 5432,
                listen: 5432
            }
        );
        let f: Forward = "5432:15432".parse().expect("a port pair should parse");
        assert_eq!(
            f,
            Forward {
                service: 5432,
                listen: 15432
            }
        );
    }

    #[test]
    fn invalid_ports_are_rejected() {
        for s in ["", "0", "65536", "1:", ":1", "1:2:3", "http"] {
            assert!(s.parse::<Forward>().is_err(), "{s:?} should be rejected");
        }
    }

    /// The guest can't listen on a port and forward to it at the same time.
    #[test]
    fn guest_port_used_twice_is_rejected() {
        let f = |service, listen| Forward { service, listen };
        check(&[f(1, 2)], &[f(3, 1)]).expect("distinct guest ports should be fine");
        assert!(check(&[f(1, 2)], &[f(2, 1)]).is_err());
        assert!(check(&[f(1, 2), f(3, 2)], &[]).is_err());
    }
}
