//! Clipboard proxy for the VM: lets the agent paste images from the host's
//! clipboard.
//!
//! The guest's `xclip` asks for the image types in the clipboard, or for one
//! image. Only images: text pastes through the terminal anyway, and the VM
//! may ask at any time, not only on Ctrl+V. Thus, passwords that the user
//! copies must never reach it. Each image sent is logged to the journal.
//!
//! Some clipboard owners, e.g. `xclip -i`, answer a request for any type
//! with their data, even if it is text. Thus, the proxy also checks that
//! the data starts like an image of the requested type.

use crate::journal;
use anyhow::{Context, Result, bail};
use std::env;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::time::timeout;

/// The image types that Claude Code pastes, except for BMP: its signature
/// is just `BM`, which text can start with as well.
const IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/webp",
    "image/gif",
];
/// Larger images are refused, which limits the memory use per request.
/// Claude Code scales images down anyway.
const MAX_IMAGE: usize = 32 << 20;
/// Below Claude Code's own timeout of 3 s for listing the types.
const TYPES_TIMEOUT: Duration = Duration::from_secs(2);
/// Below Claude Code's own timeout of 30 s for reading an image.
const IMAGE_TIMEOUT: Duration = Duration::from_secs(20);
/// Requests are one short line.
const MAX_REQUEST: u64 = 64;

/// A request from the guest's `xclip`, one line.
#[derive(Debug, PartialEq)]
enum Request<'a> {
    /// `types`: the image types in the clipboard, one per line.
    Types,
    /// `get <type>`: the image in the clipboard, in this type.
    Image(&'a str),
}

impl<'a> Request<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        match line.trim_end().split_once(' ') {
            None if line.trim_end() == "types" => Some(Self::Types),
            Some(("get", image_type)) if IMAGE_TYPES.contains(&image_type) => {
                Some(Self::Image(image_type))
            }
            _ => None,
        }
    }
}

/// Serves one request from the guest. On errors, the guest gets no data.
pub(crate) async fn handle(vm: &str, stream: UnixStream) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read.take(MAX_REQUEST))
        .read_line(&mut line)
        .await?;
    let reply = match Request::parse(&line) {
        // An empty clipboard is no error, so this isn't logged.
        Some(Request::Types) => read_clipboard("TARGETS", TYPES_TIMEOUT)
            .await
            .map_or_default(|targets| image_types(&String::from_utf8_lossy(&targets)))
            .into_bytes(),
        Some(Request::Image(image_type)) => {
            let image = read_clipboard(image_type, IMAGE_TIMEOUT).await?;
            if !is_image(image_type, &image) {
                bail!("the clipboard's {image_type} data isn't such an image");
            }
            journal::log(
                vm,
                &format!(
                    "clipboard: pasted an image ({image_type}, {} KiB)",
                    image.len() / 1024
                ),
            );
            image
        }
        None => bail!("invalid request: {:?}", line.trim_end()),
    };
    write.write_all(&reply).await?;
    write.shutdown().await?;
    Ok(())
}

/// Whether `data` starts with the signature of `image_type`.
fn is_image(image_type: &str, data: &[u8]) -> bool {
    match image_type {
        "image/png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" | "image/jpg" => data.starts_with(b"\xff\xd8\xff"),
        "image/gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "image/webp" => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}

/// The image types in xclip's list of targets, one per line.
fn image_types(targets: &str) -> String {
    targets
        .lines()
        .filter(|target| IMAGE_TYPES.contains(target))
        .map(|target| format!("{target}\n"))
        .collect()
}

/// Reads the host's clipboard in the type `target`, or the list of types for
/// `TARGETS`.
async fn read_clipboard(target: &str, limit: Duration) -> Result<Vec<u8>> {
    // xclip also works on Wayland desktops, through XWayland. This is what
    // Claude Code uses on the host if wl-paste is missing.
    let mut cmd = if env::var_os("DISPLAY").is_some() {
        let mut cmd = Command::new("xclip");
        cmd.args(["-selection", "clipboard", "-o", "-t", target]);
        cmd
    } else {
        let mut cmd = Command::new("wl-paste");
        if target == "TARGETS" {
            cmd.arg("--list-types");
        } else {
            cmd.args(["--type", target]);
        }
        cmd
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("cannot run xclip or wl-paste")?;
    let stdout = child.stdout.take().context("stdout should be piped")?;
    let mut data = Vec::new();
    let status = timeout(limit, async {
        stdout
            .take(MAX_IMAGE as u64 + 1)
            .read_to_end(&mut data)
            .await?;
        child.wait().await
    })
    .await
    .context("the clipboard didn't answer in time")??;
    if !status.success() {
        bail!("no {target} in the clipboard");
    }
    if data.len() > MAX_IMAGE {
        bail!("the image is larger than {} MiB", MAX_IMAGE >> 20);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_parsed() {
        assert_eq!(Request::parse("types\n"), Some(Request::Types));
        assert_eq!(
            Request::parse("get image/png\n"),
            Some(Request::Image("image/png"))
        );
    }

    /// Text never leaves the host, whatever the guest asks for.
    #[test]
    fn only_images_are_served() {
        for line in [
            "get text/plain\n",
            "get image/bmp\n",
            "get UTF8_STRING\n",
            "get TARGETS\n",
            "get image/png extra\n",
            "types extra\n",
            "\n",
        ] {
            assert_eq!(Request::parse(line), None, "{line:?}");
        }
    }

    /// Clipboard owners that answer every type with their text, like
    /// `xclip -i`, don't leak it.
    #[test]
    fn text_is_no_image() {
        for image_type in IMAGE_TYPES {
            assert!(!is_image(image_type, b"secret-password"), "{image_type}");
        }
        assert!(!is_image("image/bmp", b"BMW password"));
        assert!(!is_image("image/webp", b"RIFF1234WAVE"));
    }

    #[test]
    fn images_are_recognized() {
        assert!(is_image("image/png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"));
        assert!(is_image("image/jpeg", b"\xff\xd8\xff\xe0\0\x10JFIF"));
        assert!(is_image("image/gif", b"GIF89a\x01\0"));
        assert!(is_image("image/webp", b"RIFF\x24\0\0\0WEBPVP8 "));
    }

    #[test]
    fn only_image_types_are_listed() {
        let targets = "TARGETS\nUTF8_STRING\ntext/plain\nimage/png\nimage/jpeg\n";
        assert_eq!(image_types(targets), "image/png\nimage/jpeg\n");
        assert_eq!(image_types("UTF8_STRING\ntext/plain\n"), "");
    }
}
