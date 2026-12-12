//! Messages that must reach the serial console of a test machine whatever the kernel hides.
//!
//! The kernel command line has `loglevel=3`: only the messages of level 0 to 2 are printed on the
//! consoles. A line written to /dev/kmsg with the level 2 prefix ("<2>") is always printed, on the
//! serial console too. `devtool build image` and `devtool test` watch the serial console for such
//! lines to know that a step went through.

use std::io::Write;

/// Writes `text` to the kernel log at level 2 (always shown). Best effort: nothing to do if the
/// log cannot be opened (no /dev yet).
pub fn mark(text: &str) {
    if let Ok(mut log) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = log.write_all(format!("<2>{text}\n").as_bytes());
    }
}
