//! PGRAPH: state registers and method execution for the hardware rendering classes.
//!
//! Method offsets follow the SDK class layouts (programming-model §B.1, NV32.H), which match the
//! PGRAPH method windows in the register map (e.g. `URECT_COLOR` = 0x4C0304).

use alloc::vec;
use alloc::vec::Vec;

use crate::color::{Format, Rgba};
use crate::raster::{s16_pair, u16_pair, Target};
use crate::regs::*;
use crate::texmap::{Patch, Shade, TmPrimitive, TmSetup};

/// Why a method could not be executed. The caller latches TRAPPED_ADDR/DATA and raises an
/// interrupt so a resource manager can emulate it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    /// Method not implemented by the hardware class (patch methods, unknown offsets).
    Method,
    /// Invalid argument, e.g. an unsupported colour format or texels before control points.
    Data,
}

/// Per-object volatile state. Real hardware keeps one context in PGRAPH and reloads it on a
/// context switch; the model keeps one per subchannel so rebinding is free.
// UNVERIFIED: NVTR says some classes lose volatile state between operations; we keep it.
pub struct ObjState {
    pub color_format: u32,
    pub color: u32,
    rect_point: u32,
    blit_in: u32,
    /// Scratch for multi-word solid primitives: pending vertices and the running count.
    verts: [(i32, i32); 3],
    nverts: u32,
    xtmp: i32,
    vcolor: u32,
    mono_format: u32,
    mono_color: [u32; 2],
    blit_out: u32,
    ifc_point: (i32, i32),
    ifc_size: (u32, u32),
    ifc_size_in: (u32, u32),
    ifc_pos: u32,
    pub subdivide: u32,
    cps: [(i32, i32); 9],
    cp_mask: u16,
    betas: [i32; 9],
    prim: Option<TmPrimitive>,
    pub notify_armed: bool,
    /// Context word the colour format was last derived from.
    pub fmt_ctx: Option<u32>,
}

impl Default for ObjState {
    fn default() -> Self {
        ObjState {
            color_format: crate::color::LE_X1R5G5B5_P2,
            color: 0,
            rect_point: 0,
            blit_in: 0,
            verts: [(0, 0); 3],
            nverts: 0,
            xtmp: 0,
            vcolor: 0,
            mono_format: 0,
            mono_color: [0; 2],
            blit_out: 0,
            ifc_point: (0, 0),
            ifc_size: (0, 0),
            ifc_size_in: (0, 0),
            ifc_pos: 0,
            subdivide: 0x8888_0022,
            cps: [(0, 0); 9],
            cp_mask: 0,
            betas: [0; 9],
            prim: None,
            notify_armed: false,
            fmt_ctx: None,
        }
    }
}

impl ObjState {
    /// True while a texture-mapped quad is waiting for more texels.
    pub fn primitive_in_flight(&self) -> bool {
        self.prim.as_ref().map_or(false, |p| !p.is_done())
    }
}

pub struct Pgraph {
    /// Raw storage for 0x400000..0x400FFF.
    regs: Vec<u32>,
    /// Slots 0-7 = FIFO subchannels, slot 8 = direct writes to the method windows.
    pub objs: [ObjState; 9],
    /// Count of primitives completed (for tests and logging).
    pub primitives: u64,
}

pub const DIRECT_SLOT: usize = 8;

impl Pgraph {
    pub fn new() -> Pgraph {
        let mut g = Pgraph { regs: vec![0; 0x400], objs: Default::default(), primitives: 0 };
        // As the VGA BIOS leaves them on a real NV1 (Carc's rev 3): MISC with FIFO, DMA and
        // FLOWTHRU on (it reads 0x0f000111), CTX_CONTROL with the device enabled and channel
        // 0 valid. The real power-on CTX_CONTROL is unknown; "valid" keeps code that never
        // writes it working, while writing CHID invalid now raises CONTEXT_SWITCH as there.
        g.set_reg(PGRAPH_MISC, 0x0000_0111);
        g.set_reg(PGRAPH_CTX_CONTROL, 0x1001_0000);
        g
    }

    pub fn reg(&self, addr: u32) -> u32 {
        self.regs[((addr & 0xFFF) >> 2) as usize]
    }

    pub fn set_reg(&mut self, addr: u32, v: u32) {
        self.regs[((addr & 0xFFF) >> 2) as usize] = v;
    }

    pub fn read(&self, addr: u32) -> u32 {
        match addr {
            // The model executes methods synchronously, so the engine is always idle.
            PGRAPH_STATUS => 0,
            _ => self.reg(addr),
        }
    }

    pub fn write(&mut self, addr: u32, v: u32) {
        match addr {
            PGRAPH_INTR_0 | PGRAPH_INTR_1 => {
                let cur = self.reg(addr);
                self.set_reg(addr, cur & !v); // write 1 to clear
            }
            PGRAPH_STATUS => {}
            PGRAPH_MISC => {
                // Bits 27:24 are write enables for FIFO (0), DMA (4), FLOWTHRU (8), CLASS (16:12).
                let mut cur = self.reg(addr);
                for (en, mask) in [(24, 0x1u32), (25, 0x10), (26, 0x100), (27, 0x1F000)] {
                    if v & (1 << en) != 0 {
                        cur = (cur & !mask) | (v & mask);
                    }
                }
                self.set_reg(addr, cur);
            }
            _ => self.set_reg(addr, v),
        }
    }

/// Colour format implied by a context word. NVRM's mthdSetColorFormat_ (SetColorFormat is RM
    /// software) stores the index of the format in `_grColorFormatTable` = {0, 1, 2, 0x10000,
    /// 0x10001} (matched with the alpha and packed bits masked off) in context bits 12:9, and
    /// alpha in bit 13. Packing follows the class: image and texture classes take packed data,
    /// solid classes unpacked colours.
    pub fn format_from_ctx(ctx: u32, class: u8) -> u32 {
        const TABLE: [u32; 5] = [0, 1, 2, 0x10000, 0x10001];
        // Bits 12:9 = format index + 5 * buffer (grValidateRender_ adds the buffer term).
        let idx = (((ctx >> 9) & 0xF) % 5) as usize;
        let mut f = *TABLE.get(idx).unwrap_or(&0);
        if ctx & (1 << 13) != 0 {
            f |= 1 << 20;
        }
        let packed_class = matches!(class, CLASS_BTM | CLASS_QTM | CLASS_BTMB | CLASS_QTMB | CLASS_IFC | CLASS_IMAGE_FROM_MEM | CLASS_IMAGE_TO_MEM);
        // 5-bit and 8-bit-gray formats have packed forms; 32-bit ones are one per dword anyway.
        if packed_class && (idx == 0 || idx == 3 || idx == 4) {
            f |= 1 << 24;
        }
        f
    }

    /// Re-derive an object's colour format when its context changes (a direct 0x300 write, as
    /// bare-metal code without the RM does, overrides it until then).
    pub fn sync_format(&mut self, slot: usize, class: u8, ctx: u32) {
        let o = &mut self.objs[slot];
        if o.fmt_ctx != Some(ctx) {
            o.fmt_ctx = Some(ctx);
            o.color_format = Self::format_from_ctx(ctx, class);
            // CTX_SWITCH MONO_FORMAT (bit 14): 0 = LE (bit 0 first), 1 = CGA6 (bit 7 first).
            o.mono_format = (ctx >> 14) & 1;
        }
    }

    /// A primitive finished. If SetNotify armed it, hand the notifier write to the RM through the
    /// NOTIFY interrupt; grService_ reads the completing method/data from TRAPPED_ADDR/DATA and
    /// the object from CTX_SWITCH.
    pub fn complete(&mut self, slot: usize, mthd: u32, data: u32) {
        if self.objs[slot].notify_armed {
            self.objs[slot].notify_armed = false;
            let class = (self.reg(PGRAPH_MISC) >> 12) & 0x1F;
            self.set_reg(PGRAPH_TRAPPED_ADDR, class << 16 | mthd);
            self.set_reg(PGRAPH_TRAPPED_DATA, data);
            self.raise(PGRAPH_INTR_NOTIFY, 0);
        }
    }

/// Colour of the blend's second image input. NVLIB's lit-texture patch feeds it from a mono
    /// 8x8 pattern of all ones with Color1 = black, so set pattern bits select Color1.
    // UNVERIFIED: per-pixel pattern evaluation (the model picks one colour per primitive) and
    // that PATT_COLOR*_0 holds X8R8G8B8.
    pub fn blend_other(&self) -> u32 {
        let bits = self.reg(0x400610) | self.reg(0x400614);
        if bits != 0 {
            self.reg(0x400608)
        } else {
            self.reg(PGRAPH_PATT_COLOR0_0)
        }
    }

    pub fn raise(&mut self, intr0: u32, intr1: u32) {
        let a = self.reg(PGRAPH_INTR_0) | intr0;
        self.set_reg(PGRAPH_INTR_0, a);
        let b = self.reg(PGRAPH_INTR_1) | intr1;
        self.set_reg(PGRAPH_INTR_1, b);
    }

    /// PGRAPH interrupt pending towards PMC bit 12. The vblank bit (INTR_0 bit 8) is reported to
    /// PMC as the PFB unit instead (NVRM's mcService_ sends PMC bit 24 to fbService_, which acks
    /// it by writing 0x100 to PGRAPH_INTR_0).
    pub fn pending(&self) -> bool {
        (self.reg(PGRAPH_INTR_0) & self.reg(PGRAPH_INTR_EN_0) & !PGRAPH_INTR_VBLANK) != 0
            || (self.reg(PGRAPH_INTR_1) & self.reg(PGRAPH_INTR_EN_1)) != 0
    }

    pub fn vblank_pending(&self) -> bool {
        self.reg(PGRAPH_INTR_0) & self.reg(PGRAPH_INTR_EN_0) & PGRAPH_INTR_VBLANK != 0
    }

    /// Execute one method (offset 0x100..0x1FFC) on the object in `slot`.
    pub fn method(&mut self, slot: usize, class: u8, ctx: u32, mthd: u32, data: u32, tgt: &mut Target) -> Result<(), Trap> {
        match mthd {
            0x100 => return Ok(()), // SetNotifyCtxDma: the DMA object lives in RAMIN; latched only
            0x104 => {
                self.objs[slot].notify_armed = true;
                return Ok(());
            }
            // SetImageOutput/Input, SetBetaOutput...: patchcords are resource-manager software.
            0x200..=0x2FF => return Err(Trap::Method),
            // SetColorFormat too, on the drawing classes: Carc's NV1 (native14, 2026-11-03)
            // trapped the QTM's 0x300 as a software method and held PGRAPH until the ack.
            // The format itself comes from the object's context bits 12:9 (`sync_format`),
            // which NVRM's mthdSetColorFormat_ maintains.
            0x300 if matches!(class, CLASS_POINT..=CLASS_QTM | CLASS_BTMB | CLASS_QTMB) => return Err(Trap::Method),
            _ => {}
        }
        if (CLASS_BETA..=CLASS_PATTERN).contains(&class) {
            return self.state_method(class, ctx, mthd, data);
        }
        let other = self.blend_other();
        let key = chroma_key(ctx, self.reg(PGRAPH_CHROMA));
        let o = &mut self.objs[slot];
        let done = match class {
            CLASS_RECT => rect_method(o, mthd, data, tgt)?,
            CLASS_IFC => ifc_method(o, mthd, data, tgt)?,
            CLASS_BLIT => blit_method(o, mthd, data, tgt)?,
            CLASS_POINT | CLASS_LINE | CLASS_LIN | CLASS_TRIANGLE => solid_method(o, class, mthd, data, tgt)?,
            CLASS_BITMAP => mono_method(o, mthd, data, tgt)?,
            CLASS_BTM | CLASS_QTM | CLASS_BTMB | CLASS_QTMB => tm_method(o, class, ctx, mthd, data, tgt, other, key)?,
            _ => return Err(Trap::Method),
        };
        if done {
            self.primitives += 1;
            self.complete(slot, mthd, data);
        }
        Ok(())
    }
}

impl Pgraph {
    /// The "state" classes write straight into PGRAPH state registers (the same registers
    /// NVRM's grLoadPatch_ writes directly, programming-model §C).
    // UNVERIFIED: clip rectangle is stored as min = point, max = point + size (exclusive), and
    // the pattern bitmap methods 0x318/0x31C land in 0x400610/0x400614.
    fn state_method(&mut self, class: u8, ctx: u32, mthd: u32, data: u32) -> Result<(), Trap> {
        // Pattern colours arrive in the pattern object's colour format (context bits 12:9/13,
        // set by the RM) and are kept in PGRAPH as X2R10G10B10.
        // UNVERIFIED: internal register format. The 2.30 HAL writes 0x8000 through a pattern object
        // whose format is A1R5G5B5, i.e. opaque black, which is what its lit walls need.
        if class == CLASS_PATTERN && (mthd == 0x310 || mthd == 0x314) {
            let c = Format::decode(Self::format_from_ctx(ctx, CLASS_PATTERN)).map(|f| f.convert(data)).unwrap_or_default();
            let ten = |v: u8| ((v as u32) << 2) | ((v as u32) >> 6);
            let v = ten(c.r) << 20 | ten(c.g) << 10 | ten(c.b);
            self.set_reg(if mthd == 0x310 { PGRAPH_PATT_COLOR0_0 } else { 0x400608 }, v);
            return Ok(());
        }
        // The chroma key (SetColor) is kept as PGRAPH_CHROMA's A1R10G10B10 (nv1_ref.h: blue
        // 9:0, green 19:10, red 29:20, alpha 30). The key is active while alpha is set.
        // UNVERIFIED: the RM's conversion (it loads 0x40062C itself with the patch); the
        // model converts from the object's colour format like the pattern colours.
        if class == CLASS_CHROMA && mthd == 0x304 {
            let c = Format::decode(Self::format_from_ctx(ctx, CLASS_CHROMA)).map(|f| f.convert(data)).unwrap_or_default();
            let ten = |v: u8| ((v as u32) << 2) | ((v as u32) >> 6);
            let v = ((c.a != 0) as u32) << 30 | ten(c.r) << 20 | ten(c.g) << 10 | ten(c.b);
            self.set_reg(PGRAPH_CHROMA, v);
            return Ok(());
        }
        let r = match (class, mthd) {
            (CLASS_BETA, 0x300) => PGRAPH_BETA,
            (CLASS_ROP, 0x300) => PGRAPH_ROP3,
            (CLASS_PLANE, 0x304) => PGRAPH_PLANE_MASK,
            (CLASS_CLIP, 0x300) => {
                let (x, y) = s16_pair(data);
                self.set_reg(PGRAPH_ABS_UCLIP_XMIN, x as u32);
                self.set_reg(PGRAPH_ABS_UCLIP_YMIN, y as u32);
                return Ok(());
            }
            (CLASS_CLIP, 0x304) => {
                let (w, h) = u16_pair(data);
                let x = self.reg(PGRAPH_ABS_UCLIP_XMIN) as i32;
                let y = self.reg(PGRAPH_ABS_UCLIP_YMIN) as i32;
                self.set_reg(PGRAPH_ABS_UCLIP_XMAX, (x + w as i32) as u32);
                self.set_reg(PGRAPH_ABS_UCLIP_YMAX, (y + h as i32) as u32);
                return Ok(());
            }
            (CLASS_PATTERN, 0x308) => 0x400618,
            (CLASS_PATTERN, 0x310) => PGRAPH_PATT_COLOR0_0,
            (CLASS_PATTERN, 0x314) => 0x400608,
            (CLASS_PATTERN, 0x318) => 0x400610,
            (CLASS_PATTERN, 0x31C) => 0x400614,
            // SetColorFormat / SetMonochromeFormat: latched only.
            (_, 0x300) | (CLASS_PATTERN, 0x304) => return Ok(()),
            _ => return Err(Trap::Method),
        };
        self.set_reg(r, data);
        Ok(())
    }
}

fn decode_format(v: u32) -> Result<Format, Trap> {
    Format::decode(v).ok_or(Trap::Data)
}

/// Unpacked solid colour (rect, and other solid classes).
fn solid_color(o: &ObjState) -> Rgba {
    match Format::decode(o.color_format) {
        Some(f) => f.convert(if f.per_dword > 1 { o.color & ((1u64 << (32 / f.per_dword)) - 1) as u32 } else { o.color }),
        None => Rgba::rgb(255, 0, 255),
    }
}

/// NV_RENDER_SOLID_RECTANGLE (hardware class 0x0C).
fn rect_method(o: &mut ObjState, mthd: u32, data: u32, tgt: &mut Target) -> Result<bool, Trap> {
    match mthd {
        0x300 => {
            // UNVERIFIED: solid classes "must use an unpacked format"; we accept any decodable one.
            decode_format(data)?;
            o.color_format = data;
        }
        0x304 => o.color = data,
        0x400..=0x47C if mthd & 4 == 0 => o.rect_point = data,
        0x400..=0x47C => {
            let (x, y) = s16_pair(o.rect_point);
            let (w, h) = u16_pair(data);
            let c = solid_color(o);
            tgt.fill_rect(x, y, w, h, c);
            return Ok(true);
        }
        _ => return Err(Trap::Method),
    }
    Ok(false)
}

/// Solid colour of a colour word in the object's format (per-vertex colour methods).
fn color_of(o: &ObjState, c: u32) -> Rgba {
    match Format::decode(o.color_format) {
        Some(f) => f.convert(c),
        None => Rgba::rgb(255, 0, 255),
    }
}

/// Point (0x08), line (0x09), lin (0x0A, last pixel excluded) and triangle (0x0B).
/// Method layout per NV32.H: Point[32]/Line[16]/Triangle at 0x400/0x310, the 32-bit coordinate
/// forms at 0x480 (and 0x320 for Triangle32), poly/mesh forms, and per-vertex colour forms.
// UNVERIFIED: a write to element 0 of PolyLine/Trimesh (and their 32-bit/colour variants)
// starts a new strip; pixel coverage of lines (Bresenham, inclusive) and triangles (pixel
// centres, top-left rule).
fn solid_method(o: &mut ObjState, class: u8, mthd: u32, data: u32, tgt: &mut Target) -> Result<bool, Trap> {
    let pt = s16_pair;
    match mthd {
        0x300 => {
            decode_format(data)?;
            o.color_format = data;
            return Ok(false);
        }
        0x304 => {
            o.color = data;
            return Ok(false);
        }
        _ => {}
    }
    let c = solid_color(o);
    let excl = class == CLASS_LIN;
    match (class, mthd) {
        // ---- points
        (CLASS_POINT, 0x400..=0x47C) => tgt.put(pt(data).0, pt(data).1, c),
        (CLASS_POINT, 0x480..=0x4FC) if mthd & 4 == 0 => o.xtmp = data as i32,
        (CLASS_POINT, 0x480..=0x4FC) => tgt.put(o.xtmp, data as i32, c),
        (CLASS_POINT, 0x500..=0x57C) if mthd & 4 == 0 => o.vcolor = data,
        (CLASS_POINT, 0x500..=0x57C) => {
            let cc = color_of(o, o.vcolor);
            tgt.put(pt(data).0, pt(data).1, cc)
        }
        // ---- lines
        (CLASS_LINE | CLASS_LIN, 0x400..=0x47C) if mthd & 4 == 0 => o.verts[0] = pt(data),
        (CLASS_LINE | CLASS_LIN, 0x400..=0x47C) => draw_line(tgt, o.verts[0], pt(data), c, excl),
        (CLASS_LINE | CLASS_LIN, 0x480..=0x4FC) => match (mthd >> 2) & 3 {
            0 => o.verts[0].0 = data as i32,
            1 => o.verts[0].1 = data as i32,
            2 => o.xtmp = data as i32,
            _ => draw_line(tgt, o.verts[0], (o.xtmp, data as i32), c, excl),
        },
        (CLASS_LINE | CLASS_LIN, 0x500..=0x57C) => poly_to(o, mthd == 0x500, pt(data), c, excl, tgt),
        (CLASS_LINE | CLASS_LIN, 0x580..=0x5FC) if mthd & 4 == 0 => o.xtmp = data as i32,
        (CLASS_LINE | CLASS_LIN, 0x580..=0x5FC) => poly_to(o, mthd == 0x584, (o.xtmp, data as i32), c, excl, tgt),
        (CLASS_LINE | CLASS_LIN, 0x600..=0x67C) if mthd & 4 == 0 => o.vcolor = data,
        (CLASS_LINE | CLASS_LIN, 0x600..=0x67C) => {
            let cc = color_of(o, o.vcolor);
            poly_to(o, mthd == 0x604, pt(data), cc, excl, tgt)
        }
        // ---- triangles
        (CLASS_TRIANGLE, 0x310 | 0x314) => o.verts[((mthd - 0x310) >> 2) as usize] = pt(data),
        (CLASS_TRIANGLE, 0x318) => fill_triangle(tgt, o.verts[0], o.verts[1], pt(data), c),
        (CLASS_TRIANGLE, 0x320..=0x334) => {
            let k = ((mthd - 0x320) >> 2) as usize;
            if k % 2 == 0 {
                o.xtmp = data as i32;
            } else if k < 5 {
                o.verts[k / 2] = (o.xtmp, data as i32);
            } else {
                fill_triangle(tgt, o.verts[0], o.verts[1], (o.xtmp, data as i32), c);
            }
        }
        (CLASS_TRIANGLE, 0x400..=0x47C) => mesh_to(o, mthd == 0x400, pt(data), c, tgt),
        (CLASS_TRIANGLE, 0x480..=0x4FC) if mthd & 4 == 0 => o.xtmp = data as i32,
        (CLASS_TRIANGLE, 0x480..=0x4FC) => mesh_to(o, mthd == 0x484, (o.xtmp, data as i32), c, tgt),
        (CLASS_TRIANGLE, 0x500..=0x57C) => match (mthd >> 2) & 3 {
            0 => o.vcolor = data,
            1 | 2 => o.verts[(((mthd >> 2) & 3) - 1) as usize] = pt(data),
            _ => {
                let cc = color_of(o, o.vcolor);
                fill_triangle(tgt, o.verts[0], o.verts[1], pt(data), cc)
            }
        },
        (CLASS_TRIANGLE, 0x580..=0x5FC) if mthd & 4 == 0 => o.vcolor = data,
        (CLASS_TRIANGLE, 0x580..=0x5FC) => {
            let cc = color_of(o, o.vcolor);
            mesh_to(o, mthd == 0x584, pt(data), cc, tgt)
        }
        _ => return Err(Trap::Method),
    }
    Ok(true)
}

fn poly_to(o: &mut ObjState, first: bool, p: (i32, i32), c: Rgba, excl: bool, tgt: &mut Target) {
    if first {
        o.nverts = 0;
    }
    if o.nverts > 0 {
        draw_line(tgt, o.verts[0], p, c, excl);
    }
    o.verts[0] = p;
    o.nverts += 1;
}

fn mesh_to(o: &mut ObjState, first: bool, p: (i32, i32), c: Rgba, tgt: &mut Target) {
    if first {
        o.nverts = 0;
    }
    if o.nverts >= 2 {
        fill_triangle(tgt, o.verts[0], o.verts[1], p, c);
        o.verts[0] = o.verts[1];
        o.verts[1] = p;
    } else {
        o.verts[o.nverts as usize] = p;
    }
    o.nverts += 1;
}

/// Bresenham line, both endpoints inclusive unless `exclude_last`.
fn draw_line(tgt: &mut Target, a: (i32, i32), b: (i32, i32), c: Rgba, exclude_last: bool) {
    let (mut x, mut y) = a;
    let dx = (b.0 - a.0).abs();
    let dy = -(b.1 - a.1).abs();
    let sx = if a.0 < b.0 { 1 } else { -1 };
    let sy = if a.1 < b.1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        let last = x == b.0 && y == b.1;
        if !(last && exclude_last) {
            tgt.put(x, y, c);
        }
        if last {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// Flat triangle: pixel centres inside, top-left rule (shared with the texture mapper).
fn fill_triangle(tgt: &mut Target, a: (i32, i32), b: (i32, i32), c3: (i32, i32), c: Rgba) {
    use crate::texmap::{cover_cell, P};
    let p = |q: (i32, i32)| P { x: q.0 as i64 * 256, y: q.1 as i64 * 256 };
    let clip = tgt.clip;
    // A fourth corner equal to the third makes the cell's second triangle degenerate.
    cover_cell([p(a), p(b), p(c3), p(c3)], clip, |x, y| tgt.put(x, y, c));
}

/// NV_IMAGE_MONOCHROME_FROM_CPU (hardware class 0x12): 1 bpp data expanded to Color0/Color1.
// UNVERIFIED: rows are packed contiguously (no per-row padding: NVDISP's text only renders this
// way); Color0 with alpha 0 is transparent
// (A1 formats); LE = bit 0 first, CGA6 = bit 7 of each byte first.
fn mono_method(o: &mut ObjState, mthd: u32, data: u32, tgt: &mut Target) -> Result<bool, Trap> {
    match mthd {
        0x300 => {
            decode_format(data)?;
            o.color_format = data;
        }
        0x304 => o.mono_format = data,
        0x308 => o.mono_color[0] = data,
        0x30C => o.mono_color[1] = data,
        // A new Point starts a new image (NVDISP sends only Point between same-size glyphs).
        0x310 => {
            o.ifc_point = s16_pair(data);
            o.ifc_pos = 0;
        }
        0x314 => o.ifc_size = u16_pair(data),
        0x318 => {
            o.ifc_size_in = u16_pair(data);
            o.ifc_pos = 0;
        }
        0x400..=0x47C => {
            let (win, hin) = o.ifc_size_in;
            let total = win * hin;
            if win == 0 || o.ifc_pos >= total {
                return Ok(false);
            }
            let c = [color_of(o, o.mono_color[0]), color_of(o, o.mono_color[1])];
            for b in 0..32 {
                if o.ifc_pos >= total {
                    break;
                }
                let (x, row) = (o.ifc_pos % win, o.ifc_pos / win);
                o.ifc_pos += 1;
                let bit = if o.mono_format == 1 { (data >> ((b & !7) + (7 - (b & 7)))) & 1 } else { (data >> b) & 1 };
                if x < o.ifc_size.0 && row < o.ifc_size.1 {
                    tgt.put(o.ifc_point.0 + x as i32, o.ifc_point.1 + row as i32, c[bit as usize]);
                }
            }
            return Ok(o.ifc_pos >= total);
        }
        _ => return Err(Trap::Method),
    }
    Ok(false)
}

/// NV_IMAGE_BLIT (hardware class 0x10): ControlPointIn (source), ControlPointOut
/// (destination), Size triggers a screen-to-screen copy. Overlap is handled by copying through a
/// temporary buffer.
// UNVERIFIED: the source is read from the same surface as the destination, unclipped.
fn blit_method(o: &mut ObjState, mthd: u32, data: u32, tgt: &mut Target) -> Result<bool, Trap> {
    match mthd {
        0x300 => o.blit_in = data,
        0x304 => o.blit_out = data,
        0x308 => {
            let (sx, sy) = s16_pair(o.blit_in);
            let (dx, dy) = s16_pair(o.blit_out);
            let (w, h) = u16_pair(data);
            let mut buf = Vec::with_capacity((w * h) as usize);
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    buf.push(tgt.get(sx + x, sy + y));
                }
            }
            let mut k = 0;
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    if let Some(c) = buf[k] {
                        tgt.put(dx + x, dy + y, c);
                    }
                    k += 1;
                }
            }
            return Ok(true);
        }
        _ => return Err(Trap::Method),
    }
    Ok(false)
}

/// NV_IMAGE_FROM_CPU (hardware class 0x11): pixels streamed in raster order over SizeIn,
/// drawn at Point, cropped to Size.
// UNVERIFIED: how Size and SizeIn interact when they differ (cropping assumed, no scaling).
fn ifc_method(o: &mut ObjState, mthd: u32, data: u32, tgt: &mut Target) -> Result<bool, Trap> {
    match mthd {
        0x300 => {
            // UNVERIFIED: IFC "must be a packed format"; the model also accepts unpacked ones.
            decode_format(data)?;
            o.color_format = data;
        }
        0x304 => {
            o.ifc_point = s16_pair(data);
            o.ifc_pos = 0;
        }
        0x308 => o.ifc_size = u16_pair(data),
        0x30C => {
            o.ifc_size_in = u16_pair(data);
            o.ifc_pos = 0;
        }
        0x400..=0x47C => {
            let f = decode_format(o.color_format)?;
            let (win, hin) = o.ifc_size_in;
            let total = win * hin;
            let mut px = [Rgba::default(); 4];
            let n = f.unpack(data, &mut px);
            for c in px.iter().take(n) {
                if o.ifc_pos >= total || win == 0 {
                    break;
                }
                let (ix, iy) = (o.ifc_pos % win, o.ifc_pos / win);
                o.ifc_pos += 1;
                if ix < o.ifc_size.0 && iy < o.ifc_size.1 {
                    tgt.put(o.ifc_point.0 + ix as i32, o.ifc_point.1 + iy as i32, *c);
                }
            }
            return Ok(total != 0 && o.ifc_pos == total && n > 0);
        }
        _ => return Err(Trap::Method),
    }
    Ok(false)
}

/// The colour key in force for an object: context bit 5 (`CTX_CHROMA_KEY`) with an active
/// (alpha bit 30) `PGRAPH_CHROMA`, as 8-bit RGB. Texels whose RGB equals it are not drawn
/// (`NV_IMAGE_COLOR_KEY` zeroes alpha where the RGB matches, programming-model §B.6). The
/// 2.30 D3D HAL implements COLORKEYENABLE this way: the keyed QTM patch loads the chroma
/// colour, the lit QTMB patch leaves it inactive, and both contexts carry bit 5.
// UNVERIFIED: the compare precision (the model compares at the 5-bit canvas precision) and
// whether the key applies to the other image classes too (only the TM classes use it here).
fn chroma_key(ctx: u32, chroma: u32) -> Option<Rgba> {
    if ctx & CTX_CHROMA_KEY == 0 || chroma & (1 << 30) == 0 {
        return None;
    }
    Some(Rgba::rgb((chroma >> 22) as u8, (chroma >> 12) as u8, (chroma >> 2) as u8))
}

fn keyed_out(c: Rgba, key: Rgba) -> bool {
    (c.r >> 3, c.g >> 3, c.b >> 3) == (key.r >> 3, key.g >> 3, key.b >> 3)
}

/// Texture-mapped quads: BTM (0x0D), QTM (0x0E), BTMB (0x1D), QTMB (0x1E).
#[allow(clippy::too_many_arguments)]
fn tm_method(o: &mut ObjState, class: u8, ctx: u32, mthd: u32, data: u32, tgt: &mut Target, patt: u32, key: Option<Rgba>) -> Result<bool, Trap> {
    let patch = if class == CLASS_BTM || class == CLASS_BTMB { Patch::Bilinear } else { Patch::Quadratic };
    let beta_class = class == CLASS_BTMB || class == CLASS_QTMB;
    let npts = patch.points() as u32;
    match mthd {
        0x300 => {
            let f = decode_format(data)?;
            if !f.is_packed() && f.per_dword != 1 {
                return Err(Trap::Data);
            }
            o.color_format = data;
        }
        0x304 => {
            let w = (data >> 4) & 0xF;
            let h = data & 0xF;
            // Texture sides are 4..256 texels (log2 2..8); edge fields 0..8.
            let edges_ok = (16..32).step_by(4).all(|s| (data >> s) & 0xF <= 8);
            if !(2..=8).contains(&w) || !(2..=8).contains(&h) || !edges_ok {
                return Err(Trap::Data);
            }
            o.subdivide = data;
            o.cp_mask = 0;
            o.prim = None;
        }
        // ControlPointOut[] (S16 pixels) and ControlPointOut12d4[] (12.4).
        0x310..=0x333 | 0x350..=0x373 => {
            let fixed = mthd >= 0x350;
            let k = ((mthd - if fixed { 0x350 } else { 0x310 }) >> 2) as usize;
            if k as u32 >= npts {
                return Err(Trap::Method);
            }
            let (x, y) = s16_pair(data);
            o.cps[k] = if fixed { (x, y) } else { (x << 4, y << 4) };
            o.cp_mask |= 1 << k;
            // A new set of points abandons any primitive still waiting for texels.
            o.prim = None;
        }
        // ControlBetaOut[]: two S1.15 values per dword, lower-numbered point in bits 15:0.
        0x380..=0x393 if beta_class => {
            let j = ((mthd - 0x380) >> 2) as usize * 2;
            if j as u32 >= npts {
                return Err(Trap::Method);
            }
            o.betas[j] = data as u16 as i16 as i32;
            if j + 1 < 9 {
                o.betas[j + 1] = (data >> 16) as u16 as i16 as i32;
            }
        }
        0x400..=0x47C => {
            if o.prim.is_none() {
                if o.cp_mask != (1u16 << npts) - 1 {
                    return Err(Trap::Data); // INCOMPLETE_METHOD: texels before all points
                }
                // UNVERIFIED: the primitive latches when its first texel arrives, so betas may be
                // written after the points (the order nvdd32 uses) or before.
                let setup = TmSetup {
                    patch,
                    log2_w: (o.subdivide >> 4) & 0xF,
                    log2_h: o.subdivide & 0xF,
                    cps: o.cps,
                    betas: if beta_class { Some(o.betas) } else { None },
                };
                o.prim = Some(TmPrimitive::new(&setup));
                o.cp_mask = 0; // points are not retained (§B.1)
            }
            let f = decode_format(o.color_format)?;
            let shade = match (beta_class, ctx & CTX_PATCH_CONFIG_MASK) {
                // UNVERIFIED: blend patch configs 0x18-0x1C blend against the pattern (see blend_other).
                // Blend wiring per NVRM grValidateBlend_: 0x19 I0 = D, 0x1A I1 = D, 0x1B I0 = P,
                // 0x1C I1 = P; the renderer is the other input. 0x18: both inputs the same.
                // UNVERIFIED: pattern colours are X2R10G10B10 (a GDI-left 0x00008000 is then
                // near-black, which matches the HAL's lit output) and one colour per primitive.
                (true, cfg @ 0x18..=0x1C) => {
                    let pat = Format::decode(2).unwrap().convert(patt);
                    match cfg {
                        0x19 => Shade::BetaBlend { other: None, texture_is_i1: true },
                        0x1A => Shade::BetaBlend { other: None, texture_is_i1: false },
                        0x1B => Shade::BetaBlend { other: Some(pat), texture_is_i1: true },
                        0x1C => Shade::BetaBlend { other: Some(pat), texture_is_i1: false },
                        _ => Shade::Plain,
                    }
                }
                _ => Shade::Plain,
            };
            let mut tex = [Rgba::default(); 4];
            let n = f.unpack(data, &mut tex);
            if let Some(k) = key {
                for c in tex.iter_mut().take(n) {
                    if keyed_out(*c, k) {
                        c.a = 0;
                    }
                }
            }
            let prim = o.prim.as_mut().unwrap();
            if prim.is_done() {
                return Ok(false); // swallowed
            }
            let mut done = false;
            for c in tex.iter().take(n) {
                done = prim.push(*c, shade, tgt);
                if done {
                    break;
                }
            }
            return Ok(done);
        }
        _ => return Err(Trap::Method),
    }
    Ok(false)
}
