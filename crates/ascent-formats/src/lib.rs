//! Parsers for Descent 1 (registered, v1.4/1.5) data files.
//!
//! Everything here works on borrowed byte slices and is `no_std` + `alloc`, so the
//! same code runs in host-side tools/tests and in the DOS build on the P166.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod bbm;
pub mod endlevel;
pub mod fnt;
pub mod gamedata;
pub mod ham;
pub mod hog;
pub mod level;
pub mod palette;
pub mod pcx;
pub mod pig;
pub mod pof;
pub mod polymodel;
pub mod tbl;
pub mod txb;
mod reader;

pub use reader::Reader;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Ran off the end of the input while reading `what`.
    Truncated { what: &'static str, offset: usize },
    /// Magic bytes / signature did not match.
    BadMagic { what: &'static str },
    /// A field held a value that cannot be valid.
    Invalid { what: &'static str, value: i64 },
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Truncated { what, offset } => write!(f, "truncated reading {what} at offset {offset}"),
            Error::BadMagic { what } => write!(f, "bad magic for {what}"),
            Error::Invalid { what, value } => write!(f, "invalid {what}: {value}"),
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// Fixed-size, NUL-padded DOS names (8.3 or bitmap names) as a `&str`.
pub(crate) fn c_name(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    // Descent names are plain ASCII; anything else is replaced rather than failing the load.
    core::str::from_utf8(&bytes[..end]).unwrap_or("?")
}
