//! The startup line on the terminal: a spinner while the VM boots, then a
//! short summary.

use std::env;
use std::io::{self, IsTerminal, Write};
use std::time::Instant;

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const FRAME_MILLIS: u128 = 80;
// ANSI escape sequences (ECMA-48): SGR for styles, EL for erasing.
// <https://ecma-international.org/publications-and-standards/standards/ecma-48/>
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const GREEN: &str = "\x1b[32m";
const CYAN: &str = "\x1b[36m";
const RESET: &str = "\x1b[0m";
/// Erases the whole line that the cursor is in.
const ERASE_LINE: &str = "\x1b[2K";

pub(crate) struct Banner {
    start: Instant,
    details: String,
    enabled: bool,
    color: bool,
}

impl Banner {
    /// Only shown if stderr is a terminal. Honors `NO_COLOR`.
    pub(crate) fn new(start: Instant, details: String) -> Self {
        let enabled = io::stderr().is_terminal();
        Self {
            start,
            details,
            enabled,
            color: enabled && env::var_os("NO_COLOR").is_none(),
        }
    }

    /// Shows the spinner frame for the elapsed time.
    pub(crate) fn tick(&self) {
        let elapsed = self.start.elapsed();
        let frame = FRAMES[(elapsed.as_millis() / FRAME_MILLIS) as usize % FRAMES.len()];
        let status = format!("booting · {} · {:.1}s", self.details, elapsed.as_secs_f32());
        self.show(
            &format!(
                "{} {}  {}",
                self.paint(CYAN, frame),
                self.paint(BOLD, "agent-vm"),
                self.paint(DIM, &status)
            ),
            false,
        );
    }

    /// Replaces the spinner with a summary line that stays.
    pub(crate) fn ready(&self, summary: &str) {
        let status = format!(
            "ready in {:.1}s · {} · {summary}",
            self.start.elapsed().as_secs_f32(),
            self.details
        );
        self.show(
            &format!(
                "{} {}  {}",
                self.paint(GREEN, "✔"),
                self.paint(BOLD, "agent-vm"),
                self.paint(DIM, &status)
            ),
            true,
        );
    }

    /// Removes the line, e.g. before an error message.
    pub(crate) fn clear(&self) {
        self.show("", false);
    }

    fn paint(&self, style: &str, text: &str) -> String {
        if self.color {
            format!("{style}{text}{RESET}")
        } else {
            text.to_owned()
        }
    }

    /// Overwrites the current terminal line.
    fn show(&self, line: &str, newline: bool) {
        if !self.enabled {
            return;
        }
        let mut stderr = io::stderr().lock();
        let _ = write!(
            stderr,
            "\r{ERASE_LINE}{line}{}",
            if newline { "\n" } else { "" }
        );
        let _ = stderr.flush();
    }
}
