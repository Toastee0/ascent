//! HOG archives (`DESCENT.HOG`): `"DHF"` magic, then repeated
//! `{ name: [u8; 13] (NUL-padded), size: i32 LE, data: [u8; size] }` until EOF.

use alloc::vec::Vec;

use crate::{c_name, Error, Reader, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HogEntry {
    name: [u8; 13],
    pub offset: usize,
    pub size: usize,
}

impl HogEntry {
    pub fn name(&self) -> &str {
        c_name(&self.name)
    }
}

/// An index over a HOG file held in memory.
pub struct Hog<'a> {
    data: &'a [u8],
    entries: Vec<HogEntry>,
}

impl<'a> Hog<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        if r.bytes(3, "HOG magic")? != b"DHF" {
            return Err(Error::BadMagic { what: "HOG" });
        }
        let mut entries = Vec::new();
        while r.remaining() > 0 {
            let name = r.array::<13>("HOG entry name")?;
            let size = r.i32("HOG entry size")?;
            if size < 0 {
                return Err(Error::Invalid { what: "HOG entry size", value: size.into() });
            }
            let offset = r.pos();
            r.bytes(size as usize, "HOG entry data")?;
            entries.push(HogEntry { name, offset, size: size as usize });
        }
        Ok(Self { data, entries })
    }

    pub fn entries(&self) -> &[HogEntry] {
        &self.entries
    }

    /// Case-insensitive lookup, as DOS filenames are.
    pub fn get(&self, name: &str) -> Option<&'a [u8]> {
        self.entries
            .iter()
            .find(|e| e.name().eq_ignore_ascii_case(name))
            .map(|e| &self.data[e.offset..e.offset + e.size])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 13];
        out[..name.len()].copy_from_slice(name.as_bytes());
        out.extend_from_slice(&(data.len() as i32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn parses_entries_and_looks_up_case_insensitively() {
        let mut hog = b"DHF".to_vec();
        hog.extend(entry("LEVEL01.RDL", b"abc"));
        hog.extend(entry("palette.256", b""));
        hog.extend(entry("X", b"12345"));
        let h = Hog::parse(&hog).unwrap();
        assert_eq!(h.entries().len(), 3);
        assert_eq!(h.get("level01.rdl"), Some(&b"abc"[..]));
        assert_eq!(h.get("PALETTE.256"), Some(&b""[..]));
        assert_eq!(h.get("x"), Some(&b"12345"[..]));
        assert_eq!(h.get("missing"), None);
    }

    #[test]
    fn rejects_bad_magic_and_truncation() {
        assert_eq!(Hog::parse(b"XYZ").err(), Some(Error::BadMagic { what: "HOG" }));
        let mut hog = b"DHF".to_vec();
        hog.extend(entry("A", b"abcdef"));
        hog.truncate(hog.len() - 2);
        assert!(matches!(Hog::parse(&hog), Err(Error::Truncated { .. })));
    }
}
