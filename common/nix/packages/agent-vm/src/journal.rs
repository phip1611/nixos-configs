//! Logging to the user's journal via the native journald protocol.
//!
//! journald stores messages of unprivileged users in their user journal
//! (`journalctl --user -t agent-vm`) and removes them like all other logs.

use std::os::unix::net::UnixDatagram;

const SOCKET: &str = "/run/systemd/journal/socket";
pub(crate) const IDENTIFIER: &str = "agent-vm";

/// Logs `message` for the VM `vm`. Errors are ignored: logging must never
/// break a session.
pub(crate) fn log(vm: &str, message: &str) {
    // The simple `KEY=value\n` format doesn't allow newlines in values.
    let message = message.replace('\n', " ");
    let vm = vm.replace('\n', " ");
    let payload = format!(
        "SYSLOG_IDENTIFIER={IDENTIFIER}\nPRIORITY=6\nAGENT_VM={vm}\nMESSAGE={vm}: {message}\n"
    );
    if let Ok(socket) = UnixDatagram::unbound() {
        let _ = socket.send_to(payload.as_bytes(), SOCKET);
    }
}
