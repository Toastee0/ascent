//! What the Win95 build's `scores.rs` needs from its crate root, for the DOS build to use
//! that file as is (`#[path]` in main.rs): DESCENT.HI next to the EXE, in Descent's own
//! layout, read and written by the same code on both platforms.

use alloc::vec::Vec;

pub fn exe_dir() -> Vec<u8> {
    crate::dos::exe_dir().into_bytes()
}

pub fn path_in(dir: &[u8], name: &str) -> Vec<u8> {
    let mut p = dir.to_vec();
    p.extend_from_slice(name.as_bytes());
    p
}

pub fn read_file(path: &[u8]) -> Result<Vec<u8>, u16> {
    crate::dosfile::read_file(core::str::from_utf8(path).map_err(|_| 0xFFFFu16)?)
}

pub fn write_file(path: &[u8], data: &[u8]) -> bool {
    core::str::from_utf8(path).is_ok_and(|p| crate::dosfile::write_file(p, data).is_ok())
}
