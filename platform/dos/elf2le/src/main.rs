//! elf2le: convert the Ascent i386 ELF (linked by rust-lld with link.ld and
//! --emit-relocs) into an LE ("Linear Executable") bound to a DOS/32A stub.
//!
//! Input contract (enforced):
//!   * ELF32, little endian, EM_386, ET_EXEC
//!   * every SHF_ALLOC section lies in the code window [0x10000000,0x20000000)
//!     or the data window [0x20000000,0x30000000) (see link.ld)
//!   * relocations preserved with --emit-relocs (REL, implicit addends; the
//!     section contents already hold the final link-time values)
//!   * symbol `__stack_top` in the data window
//!
//! Output: <stub MZ, rebound like DOS/32A `SB /B`> + LE header + tables + pages.
//! LE object 1 = code (R+X, 32-bit), object 2 = data (R+W, 32-bit).
//! Fixups emitted:
//!   * R_386_32 into either object         -> LE source type 07h (32-bit offset)
//!   * R_386_PC32/PLT32 crossing objects   -> LE source type 08h (32-bit self-relative)
//!   * R_386_PC32/PLT32/PC16/PC8 within an object need no fixup
//!
//! Format notes were cross-checked against DOS/32A 9.12 src/dos32a/loader.asm.

use std::collections::BTreeMap;
use std::fs;
use std::process::exit;

const PAGE: u32 = 4096;
const CODE_BASE: u32 = 0x1000_0000;
const DATA_BASE: u32 = 0x2000_0000;
const WINDOW: u32 = 0x1000_0000;
const LE_HDR_SIZE: usize = 0xB0;

fn die(msg: impl AsRef<str>) -> ! {
    eprintln!("elf2le: error: {}", msg.as_ref());
    exit(1)
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[derive(Clone)]
struct Section {
    name: String,
    typ: u32,
    flags: u32,
    addr: u32,
    offset: u32,
    size: u32,
    link: u32,
    info: u32,
    entsize: u32,
}

const SHT_SYMTAB: u32 = 2;
const SHT_NOBITS: u32 = 8;
const SHT_REL: u32 = 9;
const SHT_RELA: u32 = 4;
const SHF_ALLOC: u32 = 2;
const SHN_ABS: u16 = 0xFFF1;

fn which_obj(addr: u32) -> Option<usize> {
    if (CODE_BASE..CODE_BASE + WINDOW).contains(&addr) {
        Some(0)
    } else if (DATA_BASE..DATA_BASE + WINDOW).contains(&addr) {
        Some(1)
    } else {
        None
    }
}
const OBJ_BASE: [u32; 2] = [CODE_BASE, DATA_BASE];

struct Fixup {
    src_type: u8, // 0x07 or 0x08
    src_obj: usize,
    src_off: u32, // offset within source object
    tgt_obj: usize,
    tgt_off: u32,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut input = None;
    let mut output = None;
    let mut stub = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => {
                output = args.get(i + 1).cloned();
                i += 1;
            }
            "--stub" => {
                stub = args.get(i + 1).cloned();
                i += 1;
            }
            s if !s.starts_with('-') => input = Some(s.to_string()),
            s => die(format!("unknown option {s}")),
        }
        i += 1;
    }
    let (Some(input), Some(output), Some(stub)) = (input, output, stub) else {
        eprintln!("usage: elf2le <input.elf> -o <OUTPUT.EXE> --stub <DOS32A.EXE|STUB32A.EXE>");
        exit(2)
    };

    let elf = fs::read(&input).unwrap_or_else(|e| die(format!("read {input}: {e}")));
    let stub = fs::read(&stub).unwrap_or_else(|e| die(format!("read {stub}: {e}")));

    // ---------------------------------------------------------- ELF header
    if elf.len() < 52 || &elf[0..4] != b"\x7fELF" {
        die("not an ELF file");
    }
    if elf[4] != 1 || elf[5] != 1 {
        die("need ELFCLASS32 little-endian");
    }
    if u16_at(&elf, 16) != 2 {
        die("need ET_EXEC");
    }
    if u16_at(&elf, 18) != 3 {
        die("need EM_386");
    }
    let entry = u32_at(&elf, 24);
    let shoff = u32_at(&elf, 32) as usize;
    let shentsize = u16_at(&elf, 46) as usize;
    let shnum = u16_at(&elf, 48) as usize;
    let shstrndx = u16_at(&elf, 50) as usize;

    let mut secs: Vec<Section> = (0..shnum)
        .map(|k| {
            let o = shoff + k * shentsize;
            Section {
                name: String::new(),
                typ: u32_at(&elf, o + 4),
                flags: u32_at(&elf, o + 8),
                addr: u32_at(&elf, o + 12),
                offset: u32_at(&elf, o + 16),
                size: u32_at(&elf, o + 20),
                link: u32_at(&elf, o + 24),
                info: u32_at(&elf, o + 28),
                entsize: u32_at(&elf, o + 36),
            }
        })
        .collect();
    let strtab_off = secs[shstrndx].offset as usize;
    for k in 0..secs.len() {
        let off = strtab_off + u32_at(&elf, shoff + k * shentsize) as usize;
        let end = elf[off..].iter().position(|&c| c == 0).unwrap() + off;
        secs[k].name = String::from_utf8_lossy(&elf[off..end]).into_owned();
    }

    // ---------------------------------------------------------- symbols
    let symtab = secs.iter().find(|s| s.typ == SHT_SYMTAB).cloned().unwrap_or_else(|| die("no .symtab (do not strip)"));
    let sym_strtab = secs[symtab.link as usize].offset as usize;
    let nsyms = (symtab.size / 16) as usize;
    let sym = |k: usize| -> (String, u32, u16) {
        let o = symtab.offset as usize + k * 16;
        let name_off = sym_strtab + u32_at(&elf, o) as usize;
        let end = elf[name_off..].iter().position(|&c| c == 0).unwrap() + name_off;
        (String::from_utf8_lossy(&elf[name_off..end]).into_owned(), u32_at(&elf, o + 4), u16_at(&elf, o + 14))
    };
    let stack_top = (0..nsyms)
        .map(sym)
        .find(|(n, _, _)| n == "__stack_top")
        .map(|(_, v, _)| v)
        .unwrap_or_else(|| die("symbol __stack_top not found"));

    // ---------------------------------------------------------- objects
    let mut img: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut vsize = [0u32; 2];
    for s in secs.iter().filter(|s| s.flags & SHF_ALLOC != 0 && s.size > 0) {
        let obj = which_obj(s.addr).unwrap_or_else(|| die(format!("section {} at {:#x} outside code/data windows", s.name, s.addr)));
        if which_obj(s.addr + s.size - 1) != Some(obj) {
            die(format!("section {} crosses window", s.name));
        }
        let start = (s.addr - OBJ_BASE[obj]) as usize;
        let end = start + s.size as usize;
        vsize[obj] = vsize[obj].max(end as u32);
        match s.typ {
            SHT_NOBITS => {}
            _ => {
                if img[obj].len() < end {
                    img[obj].resize(end, 0);
                }
                let src = &elf[s.offset as usize..s.offset as usize + s.size as usize];
                img[obj][start..end].copy_from_slice(src);
            }
        }
        eprintln!("  {:<14} obj{} +{:#08x} size {:#08x}{}", s.name, obj + 1, start, s.size, if s.typ == SHT_NOBITS { " (bss)" } else { "" });
    }
    if which_obj(entry) != Some(0) {
        die(format!("entry {entry:#x} not in code object"));
    }
    if which_obj(stack_top.wrapping_sub(1)) != Some(1) {
        die(format!("__stack_top {stack_top:#x} not in data object"));
    }

    // ---------------------------------------------------------- relocations
    let mut fixups: Vec<Fixup> = Vec::new();
    let (mut n_abs, mut n_rel_x, mut n_skip) = (0usize, 0usize, 0usize);
    for rs in secs.iter().filter(|s| s.typ == SHT_REL || s.typ == SHT_RELA) {
        let target = &secs[rs.info as usize];
        if target.flags & SHF_ALLOC == 0 {
            continue; // debug info etc.
        }
        if rs.typ == SHT_RELA {
            die(format!("unexpected RELA section {}", rs.name));
        }
        let src_obj = which_obj(target.addr).unwrap();
        let ent = if rs.entsize == 0 { 8 } else { rs.entsize as usize };
        for k in 0..(rs.size as usize / ent) {
            let o = rs.offset as usize + k * ent;
            let mut p = u32_at(&elf, o);
            let info = u32_at(&elf, o + 4);
            let rtype = info & 0xFF;
            let rsym = (info >> 8) as usize;
            // ET_EXEC: r_offset is a virtual address; tolerate section-relative.
            if !(target.addr..target.addr + target.size).contains(&p) {
                p = p.wrapping_add(target.addr);
                if !(target.addr..target.addr + target.size).contains(&p) {
                    die(format!("reloc offset {:#x} outside {}", u32_at(&elf, o), target.name));
                }
            }
            let file_pos = (target.offset + (p - target.addr)) as usize;
            let (sname, _sval, sshndx) = sym(rsym);
            let sym_obj = || -> Option<usize> {
                if sshndx == 0 || sshndx >= 0xFF00 {
                    None
                } else {
                    let s = &secs[sshndx as usize];
                    if s.flags & SHF_ALLOC != 0 { which_obj(s.addr) } else { None }
                }
            };
            match rtype {
                0 => {}
                1 => {
                    // R_386_32: in-place value is the final absolute address.
                    let v = u32_at(&elf, file_pos);
                    let tgt = which_obj(v).or_else(sym_obj);
                    match tgt {
                        Some(t) => {
                            fixups.push(Fixup { src_type: 0x07, src_obj, src_off: p - OBJ_BASE[src_obj], tgt_obj: t, tgt_off: v.wrapping_sub(OBJ_BASE[t]) });
                            n_abs += 1;
                        }
                        None if sshndx == SHN_ABS => n_skip += 1,
                        None => die(format!("R_386_32 at {p:#x} -> {v:#x} (sym '{sname}') resolves outside objects")),
                    }
                }
                2 | 4 => {
                    // R_386_PC32 / R_386_PLT32: value = S + A - P.
                    let v = u32_at(&elf, file_pos);
                    let t_addr = v.wrapping_add(p).wrapping_add(4);
                    let tgt = which_obj(t_addr).or_else(sym_obj);
                    match tgt {
                        Some(t) if t == src_obj => n_skip += 1,
                        Some(t) => {
                            fixups.push(Fixup { src_type: 0x08, src_obj, src_off: p - OBJ_BASE[src_obj], tgt_obj: t, tgt_off: t_addr.wrapping_sub(OBJ_BASE[t]) });
                            n_rel_x += 1;
                        }
                        None => die(format!("PC-relative reloc at {p:#x} to '{sname}' outside objects (absolute target needs a fixup we cannot express)")),
                    }
                }
                21 | 23 => {
                    // R_386_PC16 / R_386_PC8: fine only inside one object.
                    if sym_obj().map_or(false, |t| t != src_obj) {
                        die(format!("short PC-relative reloc at {p:#x} crosses objects"));
                    }
                    n_skip += 1;
                }
                other => die(format!("unsupported relocation type {other} at {p:#x} (sym '{sname}') in {}", rs.name)),
            }
        }
    }

    // ---------------------------------------------------------- pages
    // Pad each object image to whole pages; data object gets >= 1 page so the
    // last page in the file is always the last page of the last object.
    let mut npages = [0u32; 2];
    for k in 0..2 {
        if k == 1 && img[1].is_empty() {
            img[1].push(0);
        }
        npages[k] = (img[k].len() as u32).div_ceil(PAGE);
        vsize[k] = vsize[k].max(img[k].len() as u32).div_ceil(PAGE) * PAGE;
    }
    let last_page_bytes = {
        let r = img[1].len() as u32 % PAGE;
        if r == 0 { PAGE } else { r }
    };
    let total_pages = npages[0] + npages[1];
    let first_page = [1u32, 1 + npages[0]];

    // group fixup records per global page (1-based)
    let mut per_page: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    // Note: a 32-bit fixup that straddles a page end is recorded only in the
    // page where it starts. DOS/32A loads each object contiguously and patches
    // the full dword, so recording it in both pages would apply it twice.
    fixups.sort_by_key(|f| (f.src_obj, f.src_off));
    for f in &fixups {
        let gpage = first_page[f.src_obj] + f.src_off / PAGE;
        let rec = per_page.entry(gpage).or_default();
        rec.push(f.src_type);
        rec.push(0x10); // internal reference, 32-bit target offset, 8-bit object number
        rec.extend_from_slice(&((f.src_off % PAGE) as u16).to_le_bytes());
        rec.push((f.tgt_obj + 1) as u8);
        rec.extend_from_slice(&f.tgt_off.to_le_bytes());
    }

    // ---------------------------------------------------------- layout
    let bound_stub = bind_stub(&stub);
    let le_start = bound_stub.len();
    let mut le: Vec<u8> = vec![0; LE_HDR_SIZE];
    let obj_tab_off = le.len();
    for k in 0..2 {
        let flags: u32 = if k == 0 {
            0x0001 | 0x0004 | 0x2000 // readable, executable, 32-bit
        } else {
            0x0001 | 0x0002 | 0x2000 // readable, writable, 32-bit
        };
        le.extend_from_slice(&vsize[k].to_le_bytes());
        le.extend_from_slice(&OBJ_BASE[k].to_le_bytes()); // reloc base (preferred)
        le.extend_from_slice(&flags.to_le_bytes());
        le.extend_from_slice(&first_page[k].to_le_bytes());
        le.extend_from_slice(&npages[k].to_le_bytes());
        le.extend_from_slice(&0u32.to_le_bytes());
    }
    let page_map_off = le.len();
    for pg in 1..=total_pages {
        // LE page map entry: 24-bit page number (big-endian), 1 byte flags.
        // DOS/32A uses bytes [1..3] as the index into the fixup page table.
        le.push((pg >> 16) as u8);
        le.push((pg >> 8) as u8);
        le.push(pg as u8);
        le.push(0);
    }
    let res_tab_off = le.len(); // resource table (empty) == resident names start
    let name = b"ASCENT";
    le.push(name.len() as u8);
    le.extend_from_slice(name);
    le.extend_from_slice(&0u16.to_le_bytes());
    le.push(0); // end of resident names
    let entry_tab_off = le.len();
    le.push(0); // empty entry table
    let fix_page_off = le.len();
    let loader_size = fix_page_off - obj_tab_off;
    let mut recs: Vec<u8> = Vec::new();
    for pg in 1..=total_pages {
        le.extend_from_slice(&(recs.len() as u32).to_le_bytes());
        if let Some(r) = per_page.get(&pg) {
            recs.extend_from_slice(r);
        }
    }
    le.extend_from_slice(&(recs.len() as u32).to_le_bytes());
    let fix_rec_off = le.len();
    le.extend_from_slice(&recs);
    let imp_off = le.len();
    let fixup_size = imp_off - fix_page_off;
    while (le_start + le.len()) % 16 != 0 {
        le.push(0);
    }
    let data_pages_file_off = le_start + le.len();
    for k in 0..2 {
        let mut d = img[k].clone();
        if k == 0 {
            d.resize((npages[0] * PAGE) as usize, 0);
        }
        le.extend_from_slice(&d);
    }

    // ---------------------------------------------------------- header
    let h = &mut le[..LE_HDR_SIZE];
    let mut put32 = |o: usize, v: u32| h[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put32(0x04, 0); // format level
    put32(0x0C, 0); // module version
    put32(0x10, 0x0000_0200); // module flags: PM windowing compatible (as Watcom)
    put32(0x14, total_pages);
    put32(0x18, 1); // EIP object
    put32(0x1C, entry - CODE_BASE);
    put32(0x20, 2); // ESP object
    put32(0x24, stack_top - DATA_BASE);
    put32(0x28, PAGE);
    put32(0x2C, last_page_bytes);
    put32(0x30, fixup_size as u32);
    put32(0x38, loader_size as u32);
    put32(0x40, obj_tab_off as u32);
    put32(0x44, 2);
    put32(0x48, page_map_off as u32);
    put32(0x50, res_tab_off as u32);
    put32(0x54, 0);
    put32(0x58, res_tab_off as u32);
    put32(0x5C, entry_tab_off as u32);
    put32(0x68, fix_page_off as u32);
    put32(0x6C, fix_rec_off as u32);
    put32(0x70, imp_off as u32);
    put32(0x74, 0);
    put32(0x78, imp_off as u32);
    put32(0x80, data_pages_file_off as u32); // absolute file offset
    put32(0x94, 2); // auto data object
    put32(0xAC, stack_top - DATA_BASE); // informational
    h[0] = b'L';
    h[1] = b'E';
    h[0x08] = 2; // CPU: 386
    h[0x0A] = 1; // OS type (as Watcom LE)

    let mut out = bound_stub;
    // stub's e_lfanew -> LE header
    out[0x3C..0x40].copy_from_slice(&(le_start as u32).to_le_bytes());
    out.extend_from_slice(&le);
    fs::write(&output, &out).unwrap_or_else(|e| die(format!("write {output}: {e}")));

    eprintln!(
        "elf2le: {output}: {} bytes; code {} pages (vsize {:#x}), data {} pages (vsize {:#x}); entry +{:#x}, esp +{:#x}; fixups: {} abs32, {} cross-object rel32, {} same-object/abs skipped",
        out.len(), npages[0], vsize[0], npages[1], vsize[1], entry - CODE_BASE, stack_top - DATA_BASE, n_abs, n_rel_x, n_skip
    );
}

/// Rebind an MZ stub the way DOS/32A's SB /B does: move the MZ relocation
/// table to offset 40h (zero-filling the gap), fix header size/page counts.
/// The caller then stores the LE offset at 3Ch.
fn bind_stub(stub: &[u8]) -> Vec<u8> {
    if stub.len() < 0x40 || &stub[0..2] != b"MZ" {
        die("stub is not an MZ executable");
    }
    let lfarlc = u16_at(stub, 0x18) as usize;
    let nrel = u16_at(stub, 0x06) as usize;
    let mut out: Vec<u8>;
    if lfarlc == 0x40 {
        out = stub.to_vec();
    } else if lfarlc < 0x40 {
        let shift = 0x40 - lfarlc;
        out = Vec::with_capacity(stub.len() + shift);
        out.extend_from_slice(&stub[..lfarlc]);
        out.resize(0x40, 0);
        out.extend_from_slice(&stub[lfarlc..]);
        let size = out.len();
        out[0x02..0x04].copy_from_slice(&((size & 0x1FF) as u16).to_le_bytes());
        out[0x04..0x06].copy_from_slice(&(size.div_ceil(512) as u16).to_le_bytes());
        out[0x08..0x0A].copy_from_slice(&(((nrel * 4 + 0x4F) >> 4) as u16).to_le_bytes());
        out[0x18..0x1A].copy_from_slice(&0x40u16.to_le_bytes());
        // Header paragraphs must cover 40h + relocs; the image follows.
        let hdr = ((nrel * 4 + 0x4F) >> 4) * 16;
        let old_hdr = u16_at(stub, 0x08) as usize * 16;
        if hdr != old_hdr + shift {
            die(format!("stub header layout unexpected (old hdr {old_hdr:#x}, relocs {nrel}, new hdr {hdr:#x})"));
        }
    } else {
        die("stub relocation table beyond 40h; unsupported");
    }
    out[0x3C..0x40].fill(0);
    out
}
