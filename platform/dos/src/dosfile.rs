//! What the game's files need beyond `dos.rs`'s reading: create-and-write (ASCENT.CFG,
//! DESCENT.HI, screenshots), and HOG entries read one at a time (the 6.8 MB archive is
//! never held in memory on a 16 MB machine: menus, fonts, songs and briefings come out
//! of it on demand, a directory walk with seeks as `fly.rs`'s `hog_entry`).
//! Also a line to COM1 for the emulator's automation (test synchronisation).

use crate::dos::{self, Regs};
use alloc::string::String;
use alloc::vec::Vec;

fn zpath(path: &str) -> Option<[u8; 128]> {
    let p = path.as_bytes();
    if p.len() >= 128 {
        return None;
    }
    let mut buf = [0u8; 128];
    buf[..p.len()].copy_from_slice(p);
    Some(buf)
}

/// Creates (or truncates) `path` and writes `data`; DOS error code on failure.
pub fn write_file(path: &str, data: &[u8]) -> Result<(), u16> {
    let buf = zpath(path).ok_or(0xFFFFu16)?;
    let mut r = Regs { eax: 0x3C00, ecx: 0, edx: buf.as_ptr() as u32, ..Default::default() };
    dos::int21(&mut r);
    if r.carry() {
        return Err(r.eax as u16);
    }
    let h = r.eax as u16;
    let mut done = 0;
    let mut err = None;
    while done < data.len() {
        let n = (data.len() - done).min(0xFFF0);
        match dos::write_handle(h, &data[done..done + n]) {
            Ok(w) if w == n => done += n,
            Ok(_) => {
                err = Some(0xFFFE); // disk full
                break;
            }
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    let mut r = Regs { eax: 0x3E00, ebx: u32::from(h), ..Default::default() };
    dos::int21(&mut r);
    err.map_or(Ok(()), Err)
}

pub fn read_file(path: &str) -> Result<Vec<u8>, u16> {
    dos::File::open(path).and_then(|mut f| f.read_to_vec())
}

fn read_full(f: &mut dos::File, buf: &mut [u8]) -> Result<(), u16> {
    let mut done = 0;
    while done < buf.len() {
        let chunk = (buf.len() - done).min(0xFFF0);
        let n = f.read(&mut buf[done..done + chunk])?;
        if n == 0 {
            return Err(0xFFFE);
        }
        done += n;
    }
    Ok(())
}

/// A HOG's directory: names, offsets and sizes; entries are read on demand.
pub struct HogDir {
    pub path: String,
    pub entries: Vec<([u8; 13], u32, u32)>,
}

impl HogDir {
    pub fn open(path: &str) -> Result<HogDir, String> {
        let mut f = dos::File::open(path).map_err(|e| alloc::format!("{}: cannot open (DOS error {})", path, e))?;
        let size = f.size().map_err(|e| alloc::format!("{}: size (DOS error {})", path, e))? as usize;
        let mut magic = [0u8; 3];
        read_full(&mut f, &mut magic).map_err(|e| alloc::format!("{}: read (DOS error {})", path, e))?;
        if &magic != b"DHF" {
            return Err(alloc::format!("{}: not a HOG file", path));
        }
        let mut entries = Vec::with_capacity(320);
        let mut pos = 3usize;
        while pos + 17 <= size {
            let mut e = [0u8; 17];
            f.seek(0, pos as i32).map_err(|e| alloc::format!("{}: seek (DOS error {})", path, e))?;
            read_full(&mut f, &mut e).map_err(|e| alloc::format!("{}: read (DOS error {})", path, e))?;
            let mut name = [0u8; 13];
            name.copy_from_slice(&e[..13]);
            let sz = i32::from_le_bytes([e[13], e[14], e[15], e[16]]).max(0) as u32;
            entries.push((name, (pos + 17) as u32, sz));
            pos += 17 + sz as usize;
        }
        Ok(HogDir { path: String::from(path), entries })
    }

    fn name_of(e: &[u8; 13]) -> &str {
        let n = e.iter().position(|&b| b == 0).unwrap_or(13);
        core::str::from_utf8(&e[..n]).unwrap_or("")
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| Self::name_of(&e.0))
    }

    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    fn find(&self, name: &str) -> Option<(u32, u32)> {
        self.entries.iter().find(|e| Self::name_of(&e.0).eq_ignore_ascii_case(name)).map(|e| (e.1, e.2))
    }

    /// Entry `name`, read now (None if absent or unreadable).
    pub fn get(&self, name: &str) -> Option<Vec<u8>> {
        let (off, size) = self.find(name)?;
        let mut f = dos::File::open(&self.path).ok()?;
        f.seek(0, off as i32).ok()?;
        let mut v = alloc::vec![0u8; size as usize];
        read_full(&mut f, &mut v).ok()?;
        Some(v)
    }
}

/// The size of a file in bytes.
pub fn file_size(path: &str) -> Result<u32, u16> {
    dos::File::open(path)?.size()
}

/// Bytes `[off, off + len)` of a file.
pub fn read_range(path: &str, off: u32, len: u32) -> Result<Vec<u8>, u16> {
    let mut f = dos::File::open(path)?;
    f.seek(0, off as i32)?;
    let mut v = alloc::vec![0u8; len as usize];
    read_full(&mut f, &mut v)?;
    Ok(v)
}

/// Writes `line` + CRLF to COM1 (polled UART at 3F8h): the emulator automation waits on
/// these to time its injected keys and mouse moves. Harmless on a real machine.
pub fn com1(line: &str) {
    let put = |b: u8| unsafe {
        let mut spins = 0u32;
        while dos::inb(0x3FD) & 0x20 == 0 && spins < 100_000 {
            spins += 1;
        }
        dos::outb(0x3F8, b);
    };
    for &b in line.as_bytes() {
        put(b);
    }
    put(b'\r');
    put(b'\n');
}
