//! truncate — shrink or extend the size of a file.
#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io;

/// How to interpret the size argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ref {
    /// Set exact size.
    Size,
    /// Set size relative to file's current size (+/-N or N).
    Relative,
    /// Set size relative to file's allocated blocks (*N or N*).
    RRound,
}

fn parse_size(s: &str) -> Option<i128> {
    // suffixes: K M G T P E Z Y (powers of 1024), KB MB... (1000), or % of ref? keep simple
    let (num, mult) = if let Some(p) = s.strip_suffix("KiB") {
        (p, 1024i128)
    } else if let Some(p) = s.strip_suffix("KB") {
        (p, 1000)
    } else if let Some(p) = s.strip_suffix('K') {
        (p, 1024)
    } else if let Some(p) = s.strip_suffix('M') {
        (p, 1024 * 1024)
    } else if let Some(p) = s.strip_suffix('G') {
        (p, 1024 * 1024 * 1024)
    } else if let Some(p) = s.strip_suffix('B') {
        (p, 1)
    } else {
        (s, 1)
    };
    num.parse::<i128>().ok().map(|n| n * mult)
}

/// Truncate `path` to `size` bytes (must exist unless create).
pub fn truncate(path: &str, size: i128, create: bool) -> io::Result<()> {
    let f = OpenOptions::new().write(true).create(create).open(path)?;
    f.set_len(size.max(0) as u64)
}

/// Compute effective size given reference size.
pub fn effective_size(arg: &str, reference: u64, r#ref: Ref) -> Option<i128> {
    let parsed = if arg.starts_with('+') || arg.starts_with('-') {
        parse_size(arg)?
    } else {
        parse_size(arg)?
    };
    match r#ref {
        Ref::Size => {
            if arg.starts_with('+') || arg.starts_with('-') {
                Some(reference as i128 + parsed)
            } else {
                Some(parsed)
            }
        }
        Ref::Relative => Some(reference as i128 + parsed),
        Ref::RRound => {
            // allocated-block rounding: use reference rounded to block? approximate: same as size
            Some(parsed)
        }
    }
}

/// Public re-export of size parser for the CLI.
pub fn parse_size_pub(s: &str) -> Option<i128> {
    parse_size(s)
}
