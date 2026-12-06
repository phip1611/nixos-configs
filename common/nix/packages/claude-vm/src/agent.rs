//! ssh-agent proxy for the VM: forwards the guest's connections to the
//! host's agent. The private key never leaves the host's agent.

use anyhow::Result;
use std::path::Path;
use tokio::net::UnixStream;

/// Serves one connection from the guest: forwards it to the host's agent at
/// `upstream`.
pub async fn handle(mut guest: UnixStream, upstream: &Path) -> Result<()> {
    let mut agent = UnixStream::connect(upstream).await?;
    tokio::io::copy_bidirectional(&mut guest, &mut agent).await?;
    Ok(())
}
