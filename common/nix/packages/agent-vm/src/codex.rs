//! The host's Codex sessions of the current directory, for the guest to
//! import.

use anyhow::Result;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Copies the host's Codex sessions of `cwd` to `dst`, with the same
/// relative paths and modification times: Codex sorts sessions by them.
///
/// Codex keeps the sessions of all directories together, in
/// `~/.codex/sessions/YYYY/MM/DD/`. The first line of each file records the
/// session's directory. Unlike a share of the whole directory, the copy
/// gives the VM only the sessions of `cwd`.
pub(crate) fn copy_sessions(home: &Path, cwd: &Path, dst: &Path) -> Result<()> {
    // Such sessions can't be found, see `cwd_field()`.
    let Some(cwd) = cwd.to_str() else {
        return Ok(());
    };
    copy_dir(&home.join(".codex/sessions"), dst, &cwd_field(cwd))
}

/// Copies the session files in `src` and its subdirectories whose first
/// line contains `cwd_field` to `dst`.
fn copy_dir(src: &Path, dst: &Path, cwd_field: &str) -> Result<()> {
    let Ok(entries) = fs::read_dir(src) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        // Doesn't follow symlinks.
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir(&path, &dst.join(entry.file_name()), cwd_field)?;
        } else if file_type.is_file()
            && path.extension().is_some_and(|ext| ext == "jsonl")
            && first_line_matches(&first_line(&path)?, cwd_field)
        {
            fs::create_dir_all(dst)?;
            let copy = dst.join(entry.file_name());
            fs::copy(&path, &copy)?;
            File::options()
                .write(true)
                .open(&copy)?
                .set_modified(entry.metadata()?.modified()?)?;
        }
    }
    Ok(())
}

/// The first line of the file at `path`.
fn first_line(path: &Path) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(File::open(path)?).read_until(b'\n', &mut line)?;
    Ok(line)
}

/// Whether `line` is a session's metadata with the directory in `cwd_field`.
fn first_line_matches(line: &[u8], cwd_field: &str) -> bool {
    let contains = |needle: &[u8]| line.windows(needle.len()).any(|window| window == needle);
    contains(br#""type":"session_meta""#) && contains(cwd_field.as_bytes())
}

/// The `cwd` field as Codex writes it, in compact JSON. Only `"` and `\` of
/// a path need escaping. Paths with other characters that JSON escapes,
/// such as newlines, don't match, so their sessions aren't imported.
fn cwd_field(cwd: &str) -> String {
    let escaped = cwd.replace('\\', r"\\").replace('"', r#"\""#);
    format!(r#""cwd":"{escaped}""#)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session's first line, shortened, for the directory `cwd`.
    fn meta(cwd: &str) -> String {
        format!(
            r#"{{"timestamp":"2026-12-08T19:22:12.351Z","type":"session_meta","payload":{{"id":"01a2","cwd":"{cwd}","cli_version":"0.177.4"}}}}"#
        )
    }

    #[test]
    fn sessions_match_by_directory() {
        let field = cwd_field("/home/user/proj");
        assert!(first_line_matches(
            meta("/home/user/proj").as_bytes(),
            &field
        ));
        // Same prefix, different directory.
        assert!(!first_line_matches(
            meta("/home/user/proj2").as_bytes(),
            &field
        ));
        assert!(!first_line_matches(meta("/home/user").as_bytes(), &field));
        // Only the session's metadata counts, not e.g. a tool call's cwd.
        let other = r#"{"type":"response_item","payload":{"cwd":"/home/user/proj"}}"#;
        assert!(!first_line_matches(other.as_bytes(), &field));
    }

    #[test]
    fn quotes_and_backslashes_are_escaped() {
        assert_eq!(cwd_field(r#"/a"b\c"#), r#""cwd":"/a\"b\\c""#);
    }
}
