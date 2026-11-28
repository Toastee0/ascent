//! Direct3D (DirectX 5 Immediate Mode) backend over a fullscreen DirectDraw flipping chain.
//!
//! The interface the level renderer plugs into is deliberately tiny and API-agnostic:
//! plain triangle lists of [`Vertex`] (screen-space or homogeneous clip-space
//! coordinates, UV, RGBA colour/lighting) plus an optional texture id. Everything
//! Direct3D-specific (TLVERTEX packing, clipping, batching, render states, texture
//! surfaces and their pixel format) stays in here.
//!
//! Clipping is always done here, in software, and DrawPrimitive is called with
//! D3DDP_DONOTCLIP, so the result doesn't depend on how well a 1996 HAL (the NV1's)
//! handles guard bands or off-screen vertices.

use crate::dx::*;
use crate::win32::*;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

// ------------------------------------------------------------------ public interface

/// `/cga`: every frame leaves as an IBM PC XT would have shown it, CGA 320x200-class
/// pixels (2x2 blocks) in palette 1 high intensity, ordered-dithered. A joke from Carc's
/// chat (Gorgon's "Descent, now with moar CGA"); applied in [`Backend::present`].
pub static mut CGA: bool = false;

/// Black, cyan, magenta, white (palette 1, high intensity), 0..255 per channel.
const CGA_RGB: [(i32, i32, i32); 4] = [(0, 0, 0), (85, 255, 255), (255, 85, 255), (255, 255, 255)];

/// 4x4 Bayer thresholds, centred on zero (-120..105).
const BAYER4: [i32; 16] = [-120, 8, -88, 40, 72, -56, 104, -24, -72, 56, -104, 24, 120, -8, 88, -40];

/// Remaps a 16 bpp frame in place: one sample per 2x2 block, nudged by the Bayer
/// threshold, to the nearest of the four CGA colours, written back as the whole block.
fn cga_filter(p: *mut u8, pitch: usize, w: u32, h: u32, masks: (u32, u32, u32)) {
    // (shift, width) of a channel mask, by loops: trailing_zeros is TZCNT, not a P5 opcode.
    let chan = |m: u32| {
        let (mut s, mut n) = (0, 0);
        while s < 32 && m >> s & 1 == 0 {
            s += 1;
        }
        while s + n < 32 && m >> (s + n) & 1 == 1 {
            n += 1;
        }
        (s, n.clamp(1, 8))
    };
    let (rs, gs, bs) = (chan(masks.0), chan(masks.1), chan(masks.2));
    let get = |px: u32, (s, n): (u32, u32)| (((px >> s) & ((1 << n) - 1)) << (8 - n)) as i32;
    let put = |(r, g, b): (i32, i32, i32)| {
        let f = |v: i32, (s, n): (u32, u32)| ((v as u32) >> (8 - n)) << s;
        (f(r, rs) | f(g, gs) | f(b, bs)) as u16
    };
    let out = [put(CGA_RGB[0]), put(CGA_RGB[1]), put(CGA_RGB[2]), put(CGA_RGB[3])];
    for by in 0..(h / 2) as usize {
        let row0 = unsafe { p.add(by * 2 * pitch) as *mut u16 };
        let row1 = unsafe { p.add((by * 2 + 1) * pitch) as *mut u16 };
        for bx in 0..(w / 2) as usize {
            let px = unsafe { *row0.add(bx * 2) } as u32;
            let t = BAYER4[(by & 3) * 4 + (bx & 3)];
            let (r, g, b) = (get(px, rs) + t, get(px, gs) + t, get(px, bs) + t);
            let mut best = (i32::MAX, 0);
            for (k, &(cr, cg, cb)) in CGA_RGB.iter().enumerate() {
                let d = (r - cr) * (r - cr) + (g - cg) * (g - cg) + (b - cb) * (b - cb);
                if d < best.0 {
                    best = (d, k);
                }
            }
            let c = out[best.1];
            unsafe {
                *row0.add(bx * 2) = c;
                *row0.add(bx * 2 + 1) = c;
                *row1.add(bx * 2) = c;
                *row1.add(bx * 2 + 1) = c;
            }
        }
    }
}

/// One vertex of a triangle list.
///
/// * [`Space::Screen`]: `x`,`y` in pixels (top-left origin), `z` depth 0..1, `w` the
///   view-space depth (> 0) used for perspective-correct texturing (rhw = 1/w).
/// * [`Space::Clip`]: homogeneous clip coordinates in Direct3D convention: visible when
///   -w <= x <= w, -w <= y <= w (y up), 0 <= z <= w.
///
/// `rgba` is 0xAARRGGBB; the texel is modulated by it (Descent lighting = grey RGB).
#[derive(Clone, Copy, Default, Debug)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
    pub u: f32,
    pub v: f32,
    pub rgba: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Space {
    Screen,
    Clip,
}

/// Texture handle returned by [`D3dBackend::create_texture`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TexId(pub u32);

/// What the level renderer needs from a rasteriser backend.
pub trait TriangleSink {
    /// Draws `verts.len() / 3` independent triangles (any winding; no culling).
    fn draw_triangles(&mut self, tex: Option<TexId>, space: Space, verts: &[Vertex]);
    fn viewport_size(&self) -> (u32, u32);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DevKind {
    Hal,
    Rgb,
    Mmx,
    Ramp,
    Other,
}

impl DevKind {
    pub fn name(self) -> &'static str {
        match self {
            DevKind::Hal => "HAL",
            DevKind::Rgb => "RGB",
            DevKind::Mmx => "MMX",
            DevKind::Ramp => "Ramp",
            DevKind::Other => "other",
        }
    }
}

/// A Direct3D device as reported by IDirect3D2::EnumDevices.
#[derive(Clone)]
pub struct DeviceInfo {
    pub guid: GUID,
    pub name: String,
    pub desc: String,
    pub hal: D3DDEVICEDESC,
    pub hel: D3DDEVICEDESC,
    pub kind: DevKind,
}

impl DeviceInfo {
    /// The desc that describes what the device does (HAL desc for hardware devices).
    pub fn caps(&self) -> &D3DDEVICEDESC {
        if self.is_hardware() { &self.hal } else { &self.hel }
    }
    pub fn is_hardware(&self) -> bool {
        self.hal.color_model != 0
    }
    pub fn mentions_nv(&self) -> bool {
        let s = (self.name.clone() + " " + &self.desc).to_ascii_uppercase();
        s.contains("NV") || s.contains("EDGE") || s.contains("NVIDIA")
    }
}

/// Texture pixel format chosen from EnumTextureFormats.
#[derive(Clone, Copy, Default)]
pub struct TexFormat {
    pub pf: DDPIXELFORMAT,
}

impl TexFormat {
    /// 8-bit palette-indexed textures (the only format DirectX's MMX rasterizer offers).
    pub fn pal8(&self) -> bool {
        self.pf.flags & DDPF_PALETTEINDEXED8 != 0
    }
}

/// IDirectDraw2::CreatePalette and IDirectDrawSurface::SetPalette (untyped vtable slots
/// in dx.rs) and IUnknown::Release for the palette object.
unsafe fn dd_create_palette(dd: *mut IDirectDraw2, entries: &mut [[u8; 4]; 256], out: &mut *mut c_void) -> HRESULT {
    const DDPCAPS_8BIT: u32 = 0x4;
    const DDPCAPS_ALLOW256: u32 = 0x40;
    let f: unsafe extern "system" fn(*mut IDirectDraw2, u32, *mut [u8; 4], *mut *mut c_void, *mut c_void) -> HRESULT = core::mem::transmute((*(*dd).vtbl).CreatePalette);
    f(dd, DDPCAPS_8BIT | DDPCAPS_ALLOW256, entries.as_mut_ptr(), out, null_mut())
}
unsafe fn surface_set_palette(s: *mut IDirectDrawSurface, pal: *mut c_void) -> HRESULT {
    let f: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut c_void) -> HRESULT = core::mem::transmute((*(*s).vtbl).SetPalette);
    f(s, pal)
}
unsafe fn release_raw(p: &mut *mut c_void) {
    if !p.is_null() {
        let vt = *(*p as *const *const usize);
        let rel: unsafe extern "system" fn(*mut c_void) -> u32 = core::mem::transmute(*vt.add(2));
        rel(*p);
        *p = null_mut();
    }
}

pub struct Options {
    pub hwnd: HWND,
    /// Modes to try in order (width, height); bpp is always 16.
    pub modes: Vec<(u32, u32)>,
    /// Device preference; `None` = automatic (NV-named HAL > HAL > RGB > MMX > Ramp).
    pub force: Option<DevKind>,
    pub want_z: bool,
    pub bilinear: bool,
    /// Colour depths to try, in order (normally [16, 32]).
    pub bpps: Vec<u32>,
    /// No Direct3D device: a DirectDraw flipping chain only, drawn by the caller in
    /// software through `lock_back` (ascent-render::soft).
    pub soft: bool,
}

struct Texture {
    /// The texture the device draws with (video memory for a HAL, else the system copy).
    tex: *mut IDirect3DTexture2,
    surf: *mut IDirectDrawSurface,
    /// System-memory source surface and its texture interface, kept for reloads (HAL only).
    sys_surf: *mut IDirectDrawSurface,
    sys_tex: *mut IDirect3DTexture2,
    handle: u32,
}

impl Texture {
    unsafe fn release_all(&mut self) {
        release(&mut self.tex);
        release(&mut self.surf);
        release(&mut self.sys_tex);
        release(&mut self.sys_surf);
        self.handle = 0;
    }
}

pub struct D3dBackend {
    pub hwnd: HWND,
    pub dd: *mut IDirectDraw2,
    pub d3d: *mut IDirect3D2,
    pub primary: *mut IDirectDrawSurface,
    pub back: *mut IDirectDrawSurface,
    pub zbuf: *mut IDirectDrawSurface,
    /// The chosen device is NVIDIA's NV1 HAL (no Z buffer for it even when asked).
    pub nv1: bool,
    pub dev: *mut IDirect3DDevice2,
    pub viewport: *mut IDirect3DViewport2,
    pub bg_material: *mut IDirect3DMaterial2,
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    clear_pixel: u32,
    pub screen_pf: DDPIXELFORMAT,
    pub device: Option<DeviceInfo>,
    pub tex_formats: Vec<DDSURFACEDESC>,
    pub tex_format: Option<TexFormat>,
    /// The DirectDraw palette attached to every texture when `tex_format` is 8-bit
    /// palettized (`set_texture_palette`).
    tex_palette: *mut c_void,
    pub fullscreen: bool,
    pub mode_set: bool,
    textures: Vec<Texture>,
    cur_tex: u32,
    in_scene: bool,
    /// Vertices of the whole frame: batches are appended and never overwritten until the
    /// next `begin_frame`, because a driver may read them as late as EndScene (the
    /// Windows 11 HAL does). `tl_start` is where the current batch begins.
    tl: Vec<TlV>,
    tl_start: usize,
    pub stats: Stats,
    /// Clear the back buffer in `begin_frame` (colour fill).
    pub clear_target: bool,
    /// Rows `0..n` cleared by `begin_frame` (target fill and Z); `None` = the whole
    /// surface. The HUD's cockpit mode renders the 3D view into the top 2/3 only and keeps
    /// the rows below it (the cockpit) from frame to frame, per flip buffer.
    pub clear_rows: Option<u32>,
    /// Software rendering (`Options::soft`): no Direct3D device exists.
    pub soft: bool,
    /// Software rendering through the 2D blitter: a system-memory surface the frame is
    /// converted into, then BltFast'ed to the back buffer (`soft_lock`, `soft_blit`).
    sys_frame: *mut IDirectDrawSurface,
    /// Software rendering at 8 bpp: the screen's DirectDraw palette (attached to the
    /// primary) and its colours (`set_screen_palette`).
    screen_palette: *mut c_void,
    screen_rgb: [[u8; 3]; 256],
    /// The back buffer's pitch as of the last `lock_back` (for the recorder).
    back_pitch: usize,
    /// Software rendering with a system-memory frame (`enable_shadow`): `lock_back` hands
    /// out this buffer and `unlock_back` writes it to the real back buffer in one pass.
    /// Reading video memory back is slow on some cards (123 ms a frame on the Compaq's
    /// NeoMagic), so the recorder and the screenshots read this instead. Empty = off.
    shadow: Vec<u8>,
    /// Set when the surfaces were lost and restored: video-memory texture contents are gone
    /// and must be refilled by the owner of the textures (who then clears the flag).
    pub textures_lost: bool,
    blend_on: bool,
    key_on: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub frames: u32,
    pub tris_in: u32,
    pub tris_out: u32,
    pub draw_calls: u32,
    pub draw_errors: u32,
    pub flip_errors: u32,
    pub surfaces_lost: u32,
    pub last_err: HRESULT,
}

/// Logs a COM call result: "  what: OK" or "  what: FAILED 0x.. NAME". Returns success.
pub fn chk(what: &str, hr: HRESULT) -> bool {
    if hr >= 0 {
        log!("  {}: OK", what);
        true
    } else {
        log!("  {}: FAILED {}", what, Hr(hr));
        false
    }
}

// ------------------------------------------------------------------ ddraw.dll loading

pub struct DDrawDll {
    #[allow(dead_code)] // kept loaded for the life of the process
    pub module: HMODULE,
    pub create: Option<FnDirectDrawCreate>,
    pub enumerate: Option<FnDirectDrawEnumerateA>,
}

pub fn load_ddraw() -> Option<DDrawDll> {
    unsafe {
        let h = LoadLibraryA(b"DDRAW.DLL\0".as_ptr());
        if h.is_null() {
            log!("LoadLibraryA(DDRAW.DLL): failed, GetLastError={} (no DirectX installed?)", GetLastError());
            return None;
        }
        let c = GetProcAddress(h, b"DirectDrawCreate\0".as_ptr());
        let e = GetProcAddress(h, b"DirectDrawEnumerateA\0".as_ptr());
        Some(DDrawDll {
            module: h,
            create: if c.is_null() { None } else { Some(core::mem::transmute::<*const c_void, FnDirectDrawCreate>(c)) },
            enumerate: if e.is_null() { None } else { Some(core::mem::transmute::<*const c_void, FnDirectDrawEnumerateA>(e)) },
        })
    }
}

/// Opens DirectDraw and Direct3D on the display driver with 3D hardware. The primary
/// display is used when it has a Direct3D HAL (the NV1, the Verite). A 3D-only add-in
/// card (a Voodoo Graphics or Voodoo 2 next to an S3) is a secondary DirectDraw driver;
/// `DirectDrawCreate(NULL)` never reaches it, and Direct3D falls back to software on the
/// 2D card (Carc's Voodoo machine, 2026-11-02 stream). So when the primary has no HAL,
/// the first secondary driver that does is used instead.
/// Also returns the driver's name, for the startup info screen. `secondary: false`
/// (`/primary`) skips the add-in cards: in 86Box, DirectDrawCreate on the 3dfx
/// reference driver 3.01.00 hangs the whole machine (2026-11-02).
pub unsafe fn open_directdraw(ddraw: &DDrawDll, secondary: bool) -> Option<(*mut IDirectDraw2, *mut IDirect3D2, String)> {
    let create = ddraw.create?;
    let open = |guid: *mut GUID, label: &str| -> Option<(*mut IDirectDraw2, *mut IDirect3D2)> {
        let mut dd1: *mut IUnknown = null_mut();
        let mut dd: *mut IDirectDraw2 = null_mut();
        let mut d3d: *mut IDirect3D2 = null_mut();
        // Each step reaches the log file before the next: a driver that hangs the machine
        // here (86Box's Voodoo, 2026-11-02) leaves its last step behind.
        log!("  DirectDrawCreate({label}) ...");
        crate::rt::flush_log();
        let ok = chk(&alloc::format!("DirectDrawCreate({label})"), create(guid, &mut dd1, null_mut()))
            && chk("QueryInterface(IDirectDraw2)", query_interface(dd1, &IID_IDirectDraw2, &mut dd))
            && chk("QueryInterface(IDirect3D2) [needs DirectX 5+]", query_interface(dd1, &IID_IDirect3D2, &mut d3d));
        crate::rt::flush_log();
        release(&mut dd1);
        if ok {
            Some((dd, d3d))
        } else {
            release(&mut d3d);
            release(&mut dd);
            None
        }
    };
    let has_hal = |d3d: *mut IDirect3D2| {
        log!("  EnumDevices ...");
        crate::rt::flush_log();
        let hal = enum_devices_d3d2(d3d).iter().any(|d| d.kind == DevKind::Hal);
        log!("  EnumDevices: HAL {}", if hal { "yes" } else { "no" });
        crate::rt::flush_log();
        hal
    };
    // The primary's objects are let go before a secondary driver is opened (one
    // DirectDraw object at a time, as period games did), and opened again if no
    // secondary has a HAL.
    if let Some((mut dd, mut d3d)) = open(null_mut(), "NULL") {
        if !secondary || has_hal(d3d) {
            return Some((dd, d3d, String::from("primary display")));
        }
        release(&mut d3d);
        release(&mut dd);
    }
    let mut drivers: Vec<(GUID, String)> = Vec::new();
    if let Some(e) = ddraw.enumerate {
        log!("  DirectDrawEnumerateA ...");
        crate::rt::flush_log();
        chk("DirectDrawEnumerateA", e(dd_driver_cb, &mut drivers as *mut _ as *mut c_void));
        crate::rt::flush_log();
    }
    for (g, name) in drivers.iter_mut() {
        log!("  DirectDraw driver {} \"{}\": looking for Direct3D hardware", g, name);
        if let Some((mut dd, mut d3d)) = open(g, name) {
            if has_hal(d3d) {
                log!("  using {} \"{}\" (the primary display has no Direct3D hardware)", g, name);
                return Some((dd, d3d, name.clone()));
            }
            release(&mut d3d);
            release(&mut dd);
        }
    }
    open(null_mut(), "NULL").map(|(dd, d3d)| (dd, d3d, String::from("primary display")))
}

/// Collects the secondary DirectDraw drivers (the primary display's NULL GUID is skipped).
unsafe extern "system" fn dd_driver_cb(guid: *mut GUID, desc: *mut u8, _name: *mut u8, ctx: *mut c_void) -> BOOL {
    if !guid.is_null() {
        (*(ctx as *mut Vec<(GUID, String)>)).push((*guid, cstr_to_string(desc)));
    }
    1
}

// ------------------------------------------------------------------ enumeration callbacks

unsafe extern "system" fn enum_dev_cb(guid: *mut GUID, desc: *mut u8, name: *mut u8, hal: *mut D3DDEVICEDESC, hel: *mut D3DDEVICEDESC, ctx: *mut c_void) -> HRESULT {
    let list = &mut *(ctx as *mut Vec<DeviceInfo>);
    let g = if guid.is_null() { GUID::default() } else { *guid };
    let kind = if g == IID_IDirect3DHALDevice {
        DevKind::Hal
    } else if g == IID_IDirect3DRGBDevice {
        DevKind::Rgb
    } else if g == IID_IDirect3DMMXDevice {
        DevKind::Mmx
    } else if g == IID_IDirect3DRampDevice {
        DevKind::Ramp
    } else {
        DevKind::Other
    };
    let mut info = DeviceInfo {
        guid: g,
        name: cstr_to_string(name),
        desc: cstr_to_string(desc),
        hal: D3DDEVICEDESC::from_ptr(hal),
        hel: D3DDEVICEDESC::from_ptr(hel),
        kind,
    };
    if info.kind == DevKind::Other && info.is_hardware() {
        info.kind = DevKind::Hal;
    }
    list.push(info);
    D3DENUMRET_OK
}

unsafe extern "system" fn enum_texfmt_cb(sd: *mut DDSURFACEDESC, ctx: *mut c_void) -> HRESULT {
    let list = &mut *(ctx as *mut Vec<DDSURFACEDESC>);
    if !sd.is_null() {
        list.push(*sd);
    }
    D3DENUMRET_OK
}

pub fn cstr_to_string(p: *const u8) -> String {
    let mut s = String::new();
    if p.is_null() {
        return s;
    }
    unsafe {
        let mut i = 0;
        while *p.add(i) != 0 && i < 512 {
            s.push(*p.add(i) as char);
            i += 1;
        }
    }
    s
}

/// IDirect3D2 (DX5) device enumeration. Returns None if the runtime has no IDirect3D2.
pub unsafe fn enum_devices_d3d2(d3d: *mut IDirect3D2) -> Vec<DeviceInfo> {
    let mut list: Vec<DeviceInfo> = Vec::new();
    let hr = com!(d3d, EnumDevices(enum_dev_cb, &mut list as *mut _ as *mut c_void));
    chk("IDirect3D2::EnumDevices", hr);
    list
}

/// IDirect3D (DX2/DX3) enumeration, for logging caps on a pre-DX5 runtime.
pub unsafe fn enum_devices_d3d1(d3d: *mut IDirect3D) -> Vec<DeviceInfo> {
    let mut list: Vec<DeviceInfo> = Vec::new();
    let hr = com!(d3d, EnumDevices(enum_dev_cb, &mut list as *mut _ as *mut c_void));
    chk("IDirect3D::EnumDevices", hr);
    list
}

/// Device choice: forced kind if present, else NV/EDGE-named HAL > any HAL > MMX > RGB > Ramp.
/// MMX emulation is only enumerated on an MMX CPU, where it beats the RGB rasterizer (a
/// Pentium MMX 160 laptop with no 3D chip ran /play at ~1.5 fps on RGB at 640x480).
/// Only devices that can render at 16 (or, for modern Windows, 32) bpp qualify.
pub fn choose_device(devs: &[DeviceInfo], force: Option<DevKind>) -> Option<usize> {
    let ok = |d: &DeviceInfo| d.caps().device_render_bit_depth & (DDBD_16 | DDBD_32) != 0;
    let score = |d: &DeviceInfo| -> i32 {
        if !ok(d) {
            return -1;
        }
        if let Some(f) = force {
            if d.kind == f {
                return 100;
            }
        }
        match d.kind {
            DevKind::Hal if d.mentions_nv() => 50,
            DevKind::Hal => 40,
            DevKind::Mmx => 30,
            DevKind::Rgb => 20,
            DevKind::Ramp => 10,
            DevKind::Other => 5,
        }
    };
    let mut best: Option<(usize, i32)> = None;
    for (i, d) in devs.iter().enumerate() {
        let s = score(d);
        if s >= 0 && best.map_or(true, |b| s > b.1) {
            best = Some((i, s));
        }
    }
    best.map(|b| b.0)
}

// ------------------------------------------------------------------ pixel formats

/// Shift and bit count of a channel mask.
pub fn mask_info(m: u32) -> (u32, u32) {
    if m == 0 {
        return (0, 0);
    }
    // Plain loops: LLVM lowers trailing_zeros() to `rep bsf` (shown as TZCNT), which
    // the P5 audit rightly flags even though a Pentium executes it as BSF.
    let (mut shift, mut v) = (0u32, m);
    while v & 1 == 0 {
        v >>= 1;
        shift += 1;
    }
    let mut bits = 0u32;
    while v & 1 == 1 {
        v >>= 1;
        bits += 1;
    }
    (shift, bits)
}

/// Packs 8-bit r,g,b,a into a pixel of format `pf`.
pub fn pack(pf: &DDPIXELFORMAT, r: u8, g: u8, b: u8, a: u8) -> u32 {
    let ch = |v: u8, m: u32| -> u32 {
        let (s, n) = mask_info(m);
        if n == 0 {
            return 0;
        }
        ((v as u32) >> (8 - n.min(8))) << s & m
    };
    ch(r, pf.r_mask) | ch(g, pf.g_mask) | ch(b, pf.b_mask) | if pf.flags & DDPF_ALPHAPIXELS != 0 { ch(a, pf.a_mask) } else { 0 }
}

/// Unpacks a pixel to 8-bit r,g,b (bit replication to the full range).
pub fn unpack(pf: &DDPIXELFORMAT, p: u32) -> [u8; 3] {
    let ch = |m: u32| -> u8 {
        let (s, n) = mask_info(m);
        if n == 0 {
            return 0;
        }
        let v = (p & m) >> s;
        if n >= 8 {
            return (v >> (n - 8)) as u8;
        }
        // replicate the bits: 5-bit 0x1F -> 0xFF, 0x10 -> 0x84
        let (mut out, mut bits) = (0u32, 0u32);
        while bits < 8 {
            out = (out << n) | v;
            bits += n;
        }
        (out >> (bits - 8)) as u8
    };
    [ch(pf.r_mask), ch(pf.g_mask), ch(pf.b_mask)]
}

pub fn pf_string(pf: &DDPIXELFORMAT) -> String {
    let mut s = String::new();
    if pf.flags & DDPF_PALETTEINDEXED8 != 0 {
        s.push_str("8bpp palettized");
    } else if pf.flags & DDPF_PALETTEINDEXED4 != 0 {
        s.push_str("4bpp palettized");
    } else if pf.flags & DDPF_RGB != 0 {
        let (_, r) = mask_info(pf.r_mask);
        let (_, g) = mask_info(pf.g_mask);
        let (_, b) = mask_info(pf.b_mask);
        let (_, a) = if pf.flags & DDPF_ALPHAPIXELS != 0 { mask_info(pf.a_mask) } else { (0, 0) };
        let _ = core::fmt::Write::write_fmt(&mut s, format_args!("{}bpp RGB {}{}{}{}{} (R{:#x} G{:#x} B{:#x} A{:#x})",
            pf.bit_count, if a > 0 { "A" } else { "" }, if a > 0 { alloc::format!("{}", a) } else { String::new() }, r, g, b,
            pf.r_mask, pf.g_mask, pf.b_mask, pf.a_mask));
    } else if pf.flags & DDPF_FOURCC != 0 {
        let c = pf.four_cc.to_le_bytes();
        let _ = core::fmt::Write::write_fmt(&mut s, format_args!("FOURCC {}{}{}{}", c[0] as char, c[1] as char, c[2] as char, c[3] as char));
    } else {
        let _ = core::fmt::Write::write_fmt(&mut s, format_args!("flags {:#x} {}bpp", pf.flags, pf.bit_count));
    }
    s
}

/// Picks the 16-bit RGB texture format: 1555 (one alpha bit, for Descent's transparent
/// texels) if offered, else 565, else 555, else any 16-bit RGB.
pub fn choose_tex_format(list: &[DDSURFACEDESC]) -> Option<TexFormat> {
    let rgb16: Vec<&DDSURFACEDESC> = list.iter().filter(|d| d.pf.flags & DDPF_RGB != 0 && d.pf.bit_count == 16).collect();
    let is = |d: &DDSURFACEDESC, r: u32, g: u32, b: u32, a: u32| {
        d.pf.r_mask == r && d.pf.g_mask == g && d.pf.b_mask == b && (if a == 0 { d.pf.flags & DDPF_ALPHAPIXELS == 0 || d.pf.a_mask == 0 } else { d.pf.a_mask == a })
    };
    let pick = rgb16.iter().find(|d| is(d, 0x7C00, 0x3E0, 0x1F, 0x8000))
        .or_else(|| rgb16.iter().find(|d| is(d, 0xF800, 0x7E0, 0x1F, 0)))
        .or_else(|| rgb16.iter().find(|d| is(d, 0x7C00, 0x3E0, 0x1F, 0)))
        .or_else(|| rgb16.first());
    // Last: 8-bit palettized (DirectX's MMX rasterizer offers nothing else). Descent's
    // textures are 8-bit indices already, so they go up unconverted with its palette.
    let pal8 = || list.iter().find(|d| d.pf.flags & DDPF_PALETTEINDEXED8 != 0);
    pick.copied().or_else(pal8).map(|d| TexFormat { pf: d.pf })
}

// ------------------------------------------------------------------ backend

/// Vertex capacity of one frame (1 MB of D3DTLVERTEX).
const TL_FRAME_CAP: usize = 32768;

/// A D3DTLVERTEX on a 32-byte boundary, so every DrawPrimitive vertex array is aligned
/// (the HeapAlloc allocator alone only guarantees 8 bytes).
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct TlV(D3DTLVERTEX);
const _: () = assert!(core::mem::size_of::<TlV>() == 32);

impl D3dBackend {
    fn empty(hwnd: HWND) -> Self {
        D3dBackend {
            hwnd,
            dd: null_mut(),
            d3d: null_mut(),
            primary: null_mut(),
            back: null_mut(),
            zbuf: null_mut(),
            nv1: false,
            dev: null_mut(),
            viewport: null_mut(),
            bg_material: null_mut(),
            width: 0,
            height: 0,
            bpp: 0,
            clear_pixel: 0,
            screen_pf: DDPIXELFORMAT::default(),
            device: None,
            tex_formats: Vec::new(),
            tex_format: None,
            tex_palette: null_mut(),
            fullscreen: false,
            mode_set: false,
            textures: Vec::new(),
            cur_tex: 0,
            in_scene: false,
            tl: Vec::with_capacity(TL_FRAME_CAP),
            tl_start: 0,
            stats: Stats::default(),
            clear_target: true,
            clear_rows: None,
            soft: false,
            sys_frame: null_mut(),
            screen_palette: null_mut(),
            screen_rgb: [[0; 3]; 256],
            back_pitch: 0,
            shadow: Vec::new(),
            textures_lost: false,
            blend_on: false,
            key_on: false,
        }
    }

    /// Takes ownership of `dd` and `d3d` (one reference each). On error, everything
    /// created so far is released and the desktop restored by the backend's Drop.
    pub fn create(dd: *mut IDirectDraw2, d3d: *mut IDirect3D2, devices: &[DeviceInfo], opts: &Options) -> Result<D3dBackend, String> {
        let mut b = D3dBackend::empty(opts.hwnd);
        b.dd = dd;
        b.d3d = d3d;
        unsafe { b.init(devices, opts) }?;
        Ok(b)
    }

    unsafe fn init(&mut self, devices: &[DeviceInfo], opts: &Options) -> Result<(), String> {
        if opts.soft {
            return self.init_soft(opts);
        }
        let idx = choose_device(devices, opts.force).ok_or_else(|| String::from("no Direct3D device can render at 16/32 bpp"))?;
        let dev = devices[idx].clone();
        log!("Chosen device: #{} {} \"{}\" ({}) {}", idx, dev.kind.name(), dev.name, dev.desc, dev.guid);
        let hw = dev.is_hardware();

        // exclusive fullscreen
        let hr = com!(self.dd, SetCooperativeLevel(self.hwnd, DDSCL_EXCLUSIVE | DDSCL_FULLSCREEN | DDSCL_ALLOWREBOOT));
        if !chk("SetCooperativeLevel(EXCLUSIVE|FULLSCREEN|ALLOWREBOOT)", hr) {
            return Err(String::from("SetCooperativeLevel failed"));
        }
        self.fullscreen = true;

        // NVIDIA's NV1 HAL fails CreateDevice below 640x480, and switching modes again after
        // that hung the (emulated) NV1's display driver: never offer it the small modes.
        // The 2.30 HAL calls itself plain "Direct3D HAL": recognise it by NVDD32.DLL being
        // loaded (into DDHELP.EXE on Win95, see setup::nv1_hal_hosts).
        let nv1 = hw && (dev.mentions_nv() || !crate::setup::nv1_hal_hosts().is_empty());
        self.nv1 = nv1;
        let modes: Vec<(u32, u32)> = opts.modes.iter().copied().filter(|&(w, h)| !nv1 || (w >= 640 && h >= 480)).collect();
        if modes.len() < opts.modes.len() {
            log!("  NV1 HAL: modes below 640x480 dropped (its CreateDevice refuses them)");
        }

        // mode + flipping chain: every mode at 16 bpp first (the NV1 HAL needs 15/16 bpp),
        // then 32 bpp as a last resort (modern Windows lists only 32-bit modes).
        let mut done = false;
        'outer: for &bpp in &opts.bpps {
            let bd = if bpp == 16 { DDBD_16 } else { DDBD_32 };
            if dev.caps().device_render_bit_depth & bd == 0 {
                log!("  {} bpp: device can't render at this depth, skipped", bpp);
                continue;
            }
            for &(w, h) in &modes {
                let hr = com!(self.dd, SetDisplayMode(w, h, bpp, 0, 0));
                if !chk(&alloc::format!("SetDisplayMode({}x{}x{})", w, h, bpp), hr) {
                    continue;
                }
                self.mode_set = true;
                let mut sd = DDSURFACEDESC::new();
                sd.flags = DDSD_CAPS | DDSD_BACKBUFFERCOUNT;
                sd.caps.caps = DDSCAPS_PRIMARYSURFACE | DDSCAPS_FLIP | DDSCAPS_COMPLEX | DDSCAPS_3DDEVICE;
                sd.back_buffer_count = 1;
                let hr = com!(self.dd, CreateSurface(&mut sd, &mut self.primary, null_mut()));
                if !chk("CreateSurface(primary flipping chain, 1 back buffer, 3DDEVICE)", hr) {
                    continue;
                }
                let mut caps = DDSCAPS { caps: DDSCAPS_BACKBUFFER };
                let hr = com!(self.primary, GetAttachedSurface(&mut caps, &mut self.back));
                if !chk("GetAttachedSurface(BACKBUFFER)", hr) {
                    release(&mut self.primary);
                    continue;
                }
                self.width = w;
                self.height = h;
                self.bpp = bpp;
                // A device can refuse a mode the display accepts (NVIDIA's NV1 HAL fails
                // CreateDevice at 320x240): then drop the surfaces and try the next mode.
                if self.attach_device(&dev, opts, hw) {
                    done = true;
                    break 'outer;
                }
                release(&mut self.zbuf);
                release(&mut self.back);
                release(&mut self.primary);
            }
        }
        if !done {
            return Err(String::from("no fullscreen mode where the device can render (see the log above)"));
        }
        self.device = Some(dev.clone());

        let mut hal = D3DDEVICEDESC::new();
        let mut hel = D3DDEVICEDESC::new();
        let hr = com!(self.dev, GetCaps(&mut hal, &mut hel));
        chk("IDirect3DDevice2::GetCaps", hr);
        self.finish_init(&dev, opts, &hal, &hel, hw)
    }

    /// Locks (creating it the first time) a system-memory surface the size of the screen
    /// in the back buffer's format: (pointer, pitch in bytes).
    pub fn soft_lock(&mut self) -> Option<(*mut u8, usize)> {
        unsafe {
            if self.sys_frame.is_null() {
                let mut sd = DDSURFACEDESC::new();
                sd.flags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT;
                sd.width = self.width;
                sd.height = self.height;
                sd.pf = self.screen_pf;
                sd.caps.caps = DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY;
                if !chk("CreateSurface(system-memory frame for BltFast)", com!(self.dd, CreateSurface(&mut sd, &mut self.sys_frame, null_mut()))) {
                    self.sys_frame = null_mut();
                    return None;
                }
            }
            let mut sd = DDSURFACEDESC::new();
            let hr = com!(self.sys_frame, Lock(null_mut(), &mut sd, DDLOCK_WAIT, null_mut()));
            if hr < 0 {
                self.note_err(hr);
                return None;
            }
            Some((sd.surface as *mut u8, sd.pitch as usize))
        }
    }

    /// Unlocks the system-memory frame and blits its top `rows` rows to the back buffer.
    pub fn soft_blit(&mut self, p: *mut u8, rows: u32) {
        unsafe {
            com!(self.sys_frame, Unlock(p as *mut c_void));
            let mut r = RECT { left: 0, top: 0, right: self.width as i32, bottom: rows.min(self.height) as i32 };
            let f: unsafe extern "system" fn(*mut IDirectDrawSurface, u32, u32, *mut IDirectDrawSurface, *mut RECT, u32) -> HRESULT = core::mem::transmute((*(*self.back).vtbl).BltFast);
            const DDBLTFAST_WAIT: u32 = 0x10;
            let hr = f(self.back, 0, 0, self.sys_frame, &mut r, DDBLTFAST_WAIT);
            if hr < 0 {
                self.note_err(hr);
            }
        }
    }

    /// Software rendering: exclusive fullscreen and a 16-bit flipping chain, no device.
    unsafe fn init_soft(&mut self, opts: &Options) -> Result<(), String> {
        log!("Chosen device: software (ascent-render::soft into the back buffer, no Direct3D)");
        let hr = com!(self.dd, SetCooperativeLevel(self.hwnd, DDSCL_EXCLUSIVE | DDSCL_FULLSCREEN | DDSCL_ALLOWREBOOT));
        if !chk("SetCooperativeLevel(EXCLUSIVE|FULLSCREEN|ALLOWREBOOT)", hr) {
            return Err(String::from("SetCooperativeLevel failed"));
        }
        self.fullscreen = true;
        self.soft = true;
        for &(w, h) in &opts.modes {
            if self.create_soft_chain(w, h, 16) {
                return Ok(());
            }
        }
        Err(String::from("no 16-bit fullscreen mode with a flipping chain"))
    }

    /// Software rendering: sets the display mode `w x h x bpp` and creates a flipping
    /// chain on it (at 8 bpp with the screen palette attached). False if either fails.
    unsafe fn create_soft_chain(&mut self, w: u32, h: u32, bpp: u32) -> bool {
        if !chk(&alloc::format!("SetDisplayMode({}x{}x{})", w, h, bpp), com!(self.dd, SetDisplayMode(w, h, bpp, 0, 0))) {
            return false;
        }
        self.mode_set = true;
        let mut sd = DDSURFACEDESC::new();
        sd.flags = DDSD_CAPS | DDSD_BACKBUFFERCOUNT;
        sd.caps.caps = DDSCAPS_PRIMARYSURFACE | DDSCAPS_FLIP | DDSCAPS_COMPLEX;
        sd.back_buffer_count = 1;
        if !chk("CreateSurface(primary flipping chain, 1 back buffer)", com!(self.dd, CreateSurface(&mut sd, &mut self.primary, null_mut()))) {
            return false;
        }
        let mut caps = DDSCAPS { caps: DDSCAPS_BACKBUFFER };
        if !chk("GetAttachedSurface(BACKBUFFER)", com!(self.primary, GetAttachedSurface(&mut caps, &mut self.back))) {
            release(&mut self.primary);
            return false;
        }
        let mut d = DDSURFACEDESC::new();
        chk("back buffer GetSurfaceDesc", com!(self.back, GetSurfaceDesc(&mut d)));
        self.screen_pf = d.pf;
        self.width = w;
        self.height = h;
        self.bpp = bpp;
        if bpp == 8 && !self.attach_screen_palette() {
            release(&mut self.back);
            release(&mut self.primary);
            return false;
        }
        log!("Running on: software at {}x{}x{} ({})", w, h, bpp, pf_string(&d.pf));
        true
    }

    /// Software rendering: switches the screen to `bpp` (8 or 16) at the current size,
    /// recreating the flipping chain. At 8 bpp the back buffer holds palette indices shown
    /// through `set_screen_palette`'s colours. On failure the previous depth is restored
    /// and false returned.
    pub fn set_soft_depth(&mut self, bpp: u32) -> bool {
        if !self.soft || bpp == self.bpp {
            return self.soft;
        }
        let (w, h, old) = (self.width, self.height, self.bpp);
        log!("  software: {} -> {} bpp: releasing the flipping chain", old, bpp);
        unsafe {
            release(&mut self.sys_frame);
            if !self.primary.is_null() {
                surface_set_palette(self.primary, null_mut());
            }
            release_raw(&mut self.screen_palette);
            release(&mut self.back);
            release(&mut self.primary);
            log!("  software: chain released");
            if self.create_soft_chain(w, h, bpp) {
                return true;
            }
            if !self.create_soft_chain(w, h, old) {
                log!("  software: could not restore {}x{}x{}", w, h, old);
            }
        }
        false
    }

    /// The 8-bit screen's colours (8 bits per channel), applied now if the screen is
    /// 8-bit and whenever it becomes so.
    pub fn set_screen_palette(&mut self, rgb: &[[u8; 3]; 256]) {
        self.screen_rgb = *rgb;
        if self.bpp == 8 {
            crate::record::palette(rgb);
        }
        if self.bpp != 8 || self.primary.is_null() {
            return;
        }
        unsafe {
            if self.screen_palette.is_null() {
                self.attach_screen_palette();
                return;
            }
            // IDirectDrawPalette::SetEntries (vtable slot 6): new colours on the palette
            // already attached (screen flashes change it many times a second).
            let mut e = [[0u8; 4]; 256];
            for (d, c) in e.iter_mut().zip(&self.screen_rgb) {
                *d = [c[0], c[1], c[2], 0];
            }
            let vt = *(self.screen_palette as *const *const usize);
            let set: unsafe extern "system" fn(*mut c_void, u32, u32, u32, *mut [u8; 4]) -> HRESULT = core::mem::transmute(*vt.add(6));
            let hr = set(self.screen_palette, 0, 0, 256, e.as_mut_ptr());
            if hr < 0 {
                self.note_err(hr);
            }
        }
    }

    unsafe fn attach_screen_palette(&mut self) -> bool {
        release_raw(&mut self.screen_palette);
        let mut e = [[0u8; 4]; 256];
        for (d, c) in e.iter_mut().zip(&self.screen_rgb) {
            *d = [c[0], c[1], c[2], 0];
        }
        if !chk("CreatePalette(screen, 256 entries)", dd_create_palette(self.dd, &mut e, &mut self.screen_palette)) {
            self.screen_palette = null_mut();
            return false;
        }
        chk("primary SetPalette", surface_set_palette(self.primary, self.screen_palette))
    }

    /// Back buffer format, optional Z buffer and the Direct3D device on the current
    /// flipping chain. False if the device can't be created on it.
    unsafe fn attach_device(&mut self, dev: &DeviceInfo, opts: &Options, hw: bool) -> bool {
        let mut sd = DDSURFACEDESC::new();
        let hr = com!(self.back, GetSurfaceDesc(&mut sd));
        chk("back buffer GetSurfaceDesc", hr);
        self.screen_pf = sd.pf;
        log!("  back buffer: {}x{} pitch {} caps {:#x} format {}", sd.width, sd.height, sd.pitch, sd.caps.caps, pf_string(&sd.pf));

        // Z buffer, if the device offers one (16-bit; vidmem for HAL, sysmem for software)
        let zdepths = dev.caps().device_z_buffer_bit_depth;
        // Never on the NV1: its quads are drawn in painter's order (and its HAL's Z is
        // untested here).
        if opts.want_z && !self.nv1 && zdepths & DDBD_16 != 0 {
            let mut zd = DDSURFACEDESC::new();
            zd.flags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_ZBUFFERBITDEPTH;
            zd.width = self.width;
            zd.height = self.height;
            zd.u1 = 16;
            zd.caps.caps = DDSCAPS_ZBUFFER | if hw { DDSCAPS_VIDEOMEMORY } else { DDSCAPS_SYSTEMMEMORY };
            let hr = com!(self.dd, CreateSurface(&mut zd, &mut self.zbuf, null_mut()));
            if chk("CreateSurface(16-bit Z buffer)", hr) {
                let hr = com!(self.back, AddAttachedSurface(self.zbuf));
                if !chk("back->AddAttachedSurface(Z)", hr) {
                    release(&mut self.zbuf);
                }
            }
        } else {
            log!("  Z buffer: not created (device Z depths {:#x}, wanted={}{})", zdepths, opts.want_z, if self.nv1 { ", NV1" } else { "" });
        }

        // device
        let cw0 = fpu_cw();
        let hr = com!(self.d3d, CreateDevice(&dev.guid, self.back, &mut self.dev));
        log!("  FPU control word before/after CreateDevice: {:#06x} / {:#06x}", cw0, fpu_cw());
        chk(&alloc::format!("IDirect3D2::CreateDevice({}) at {}x{}", dev.kind.name(), self.width, self.height), hr)
    }

    /// The rest of `init` once a device exists on a mode.
    #[allow(unused_variables)]
    unsafe fn finish_init(&mut self, dev: &DeviceInfo, opts: &Options, hal: &D3DDEVICEDESC, hel: &D3DDEVICEDESC, hw: bool) -> Result<(), String> {
        // texture formats
        let mut fmts: Vec<DDSURFACEDESC> = Vec::new();
        let hr = com!(self.dev, EnumTextureFormats(enum_texfmt_cb, &mut fmts as *mut _ as *mut c_void));
        chk("IDirect3DDevice2::EnumTextureFormats", hr);
        self.tex_formats = fmts;
        self.tex_format = choose_tex_format(&self.tex_formats);
        match &self.tex_format {
            Some(f) => log!("  texture format chosen: {}", pf_string(&f.pf)),
            None => log!("  texture format: no 16-bit RGB format offered; textures disabled"),
        }

        // viewport
        let hr = com!(self.d3d, CreateViewport(&mut self.viewport, null_mut()));
        if !chk("IDirect3D2::CreateViewport", hr) {
            return Err(String::from("CreateViewport failed"));
        }
        let hr = com!(self.dev, AddViewport(self.viewport));
        if !chk("IDirect3DDevice2::AddViewport", hr) {
            return Err(String::from("AddViewport failed"));
        }
        let mut vp = D3DVIEWPORT2 {
            size: core::mem::size_of::<D3DVIEWPORT2>() as u32,
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
            clip_x: -1.0,
            clip_y: 1.0,
            clip_width: 2.0,
            clip_height: 2.0,
            min_z: 0.0,
            max_z: 1.0,
        };
        let hr = com!(self.viewport, SetViewport2(&mut vp));
        if !chk("IDirect3DViewport2::SetViewport2", hr) {
            return Err(String::from("SetViewport2 failed"));
        }
        let hr = com!(self.dev, SetCurrentViewport(self.viewport));
        if !chk("IDirect3DDevice2::SetCurrentViewport", hr) {
            return Err(String::from("SetCurrentViewport failed"));
        }
        self.set_background(0.0, 0.0, 0.0);

        // render states
        let c = *dev.caps();
        let tri = c.tri_caps;
        let persp = tri.texture_caps & D3DPTEXTURECAPS_PERSPECTIVE != 0;
        let blend = if tri.texture_blend_caps & D3DPTBLENDCAPS_MODULATE != 0 {
            D3DTBLEND_MODULATE
        } else if tri.texture_blend_caps & D3DPTBLENDCAPS_COPY != 0 {
            D3DTBLEND_COPY
        } else {
            D3DTBLEND_DECAL
        };
        let filt = if opts.bilinear { D3DFILTER_LINEAR } else { D3DFILTER_NEAREST };
        let z = !self.zbuf.is_null();
        for (name, rs, v) in [
            ("SHADEMODE=GOURAUD", D3DRENDERSTATE_SHADEMODE, D3DSHADE_GOURAUD),
            ("FILLMODE=SOLID", D3DRENDERSTATE_FILLMODE, D3DFILL_SOLID),
            ("CULLMODE=NONE", D3DRENDERSTATE_CULLMODE, D3DCULL_NONE),
            ("TEXTUREPERSPECTIVE", D3DRENDERSTATE_TEXTUREPERSPECTIVE, persp as u32),
            ("TEXTUREMAPBLEND", D3DRENDERSTATE_TEXTUREMAPBLEND, blend),
            ("TEXTUREMAG", D3DRENDERSTATE_TEXTUREMAG, filt),
            ("TEXTUREMIN", D3DRENDERSTATE_TEXTUREMIN, filt),
            ("TEXTUREADDRESS=WRAP", D3DRENDERSTATE_TEXTUREADDRESS, D3DTADDRESS_WRAP),
            ("DITHERENABLE", D3DRENDERSTATE_DITHERENABLE, 1),
            ("SPECULARENABLE=0", D3DRENDERSTATE_SPECULARENABLE, 0),
            ("ALPHABLENDENABLE=0", D3DRENDERSTATE_ALPHABLENDENABLE, 0),
            ("ZENABLE", D3DRENDERSTATE_ZENABLE, z as u32),
            ("ZWRITEENABLE", D3DRENDERSTATE_ZWRITEENABLE, z as u32),
            ("ZFUNC=LESSEQUAL", D3DRENDERSTATE_ZFUNC, D3DCMP_LESSEQUAL),
        ] {
            let hr = com!(self.dev, SetRenderState(rs, v));
            chk(&alloc::format!("SetRenderState({}, {})", name, v), hr);
        }
        Ok(())
    }

    /// Background colour used by [`begin_frame`]: a colour-fill value for the back
    /// buffer, plus the viewport's background material (DX5 wants one set).
    pub fn set_background(&mut self, r: f32, g: f32, b: f32) {
        let q = |f: f32| (f.max(0.0).min(1.0) * 255.0 + 0.5) as u8;
        self.clear_pixel = pack(&self.screen_pf, q(r), q(g), q(b), 0);
        unsafe {
            if self.bg_material.is_null() {
                let hr = com!(self.d3d, CreateMaterial(&mut self.bg_material, null_mut()));
                if !chk("IDirect3D2::CreateMaterial(background)", hr) {
                    return;
                }
            }
            let mut m = D3DMATERIAL { size: core::mem::size_of::<D3DMATERIAL>() as u32, ..Default::default() };
            m.diffuse = D3DCOLORVALUE { r, g, b, a: 1.0 };
            m.ambient = m.diffuse;
            m.ramp_size = 1;
            let hr = com!(self.bg_material, SetMaterial(&mut m));
            let mut h = 0u32;
            let hr2 = com!(self.bg_material, GetHandle(self.dev, &mut h));
            let hr3 = com!(self.viewport, SetBackground(h));
            if hr < 0 || hr2 < 0 || hr3 < 0 {
                log!("  background material: SetMaterial {} GetHandle {} SetBackground {}", Hr(hr), Hr(hr2), Hr(hr3));
            }
        }
    }

    /// Creates a texture from 0xAARRGGBB texels (alpha < 128 = transparent if the
    /// format has an alpha bit). Sizes must satisfy the device's caps (pow2/square).
    pub fn create_texture(&mut self, w: u32, h: u32, argb: &[u32]) -> Result<TexId, String> {
        let fmt = self.tex_format.ok_or_else(|| String::from("no texture format"))?;
        if fmt.pal8() {
            return Err(String::from("8-bit palettized textures only (the game's path handles these; the probe's RGB test textures don't)"));
        }
        let id = match self.create_texture_quiet(w, h) {
            Ok(id) => id,
            Err(hr) => {
                log!("  CreateSurface/QI(texture {}x{}): FAILED {}", w, h, Hr(hr));
                return Err(String::from("texture surface"));
            }
        };
        let r = self.fill_texture16(id, |y, row| {
            for (x, p) in row.iter_mut().enumerate() {
                let c = argb[y * w as usize + x];
                *p = pack(&fmt.pf, (c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8) as u16;
            }
        });
        if let Err(hr) = r {
            log!("  texture fill/Load/GetHandle: FAILED {}", Hr(hr));
            self.destroy_texture(id);
            return Err(String::from("texture fill"));
        }
        let t = &self.textures[id.0 as usize];
        log!("  texture {}x{}: {} handle {:#x}", w, h, if t.sys_surf.is_null() { "system memory" } else { "video memory (Load)" }, t.handle);
        Ok(id)
    }

    /// Creates an empty `w x h` texture in the chosen 16-bit format, without logging.
    /// For a hardware device the drawn copy is a `VIDEOMEMORY|ALLOCONLOAD` surface, so
    /// video memory is only taken by the first [`Self::fill_texture16`] (whose Load then
    /// fails when video memory is full).
    pub fn create_texture_quiet(&mut self, w: u32, h: u32) -> Result<TexId, HRESULT> {
        let fmt = self.tex_format.ok_or(E_FAIL)?;
        let hw = self.device.as_ref().map_or(false, |d| d.is_hardware());
        unsafe {
            let mut sd = DDSURFACEDESC::new();
            sd.flags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT;
            sd.width = w;
            sd.height = h;
            sd.pf = fmt.pf;
            sd.caps.caps = DDSCAPS_TEXTURE | DDSCAPS_SYSTEMMEMORY;
            let mut t = Texture { tex: null_mut(), surf: null_mut(), sys_surf: null_mut(), sys_tex: null_mut(), handle: 0 };
            let mut sys: *mut IDirectDrawSurface = null_mut();
            let hr = com!(self.dd, CreateSurface(&mut sd, &mut sys, null_mut()));
            if hr < 0 {
                return Err(hr);
            }
            let mut sys_tex: *mut IDirect3DTexture2 = null_mut();
            let hr = query_interface(sys, &IID_IDirect3DTexture2, &mut sys_tex);
            if hr < 0 {
                release(&mut sys);
                return Err(hr);
            }
            if hw {
                let mut vd = sd;
                vd.caps.caps = DDSCAPS_TEXTURE | DDSCAPS_VIDEOMEMORY | DDSCAPS_ALLOCONLOAD;
                let mut vs: *mut IDirectDrawSurface = null_mut();
                let hr = com!(self.dd, CreateSurface(&mut vd, &mut vs, null_mut()));
                let mut vt: *mut IDirect3DTexture2 = null_mut();
                let hr = if hr >= 0 { query_interface(vs, &IID_IDirect3DTexture2, &mut vt) } else { hr };
                if hr < 0 {
                    release(&mut vs);
                    release(&mut sys_tex);
                    release(&mut sys);
                    return Err(hr);
                }
                t.tex = vt;
                t.surf = vs;
                t.sys_surf = sys;
                t.sys_tex = sys_tex;
            } else {
                t.tex = sys_tex;
                t.surf = sys;
            }
            if fmt.pal8() && !self.tex_palette.is_null() {
                for s in [t.sys_surf, t.surf] {
                    if !s.is_null() {
                        surface_set_palette(s, self.tex_palette);
                    }
                }
            }
            self.textures.push(t);
            Ok(TexId(self.textures.len() as u32 - 1))
        }
    }

    /// Fills a texture: `f(y, row)` writes each row of 16-bit texels. For a hardware
    /// device the system copy is then Loaded into video memory. Gets the handle the
    /// first time. Allocation-free.
    pub fn fill_texture16(&mut self, id: TexId, mut f: impl FnMut(usize, &mut [u16])) -> Result<(), HRESULT> {
        let dev = self.dev;
        let t = self.textures.get_mut(id.0 as usize).ok_or(E_FAIL)?;
        if t.tex.is_null() {
            return Err(E_FAIL);
        }
        unsafe {
            let src = if t.sys_surf.is_null() { t.surf } else { t.sys_surf };
            let mut ld = DDSURFACEDESC::new();
            let hr = com!(src, Lock(null_mut(), &mut ld, DDLOCK_WAIT, null_mut()));
            if hr < 0 {
                return Err(hr);
            }
            for y in 0..ld.height as usize {
                let row = core::slice::from_raw_parts_mut((ld.surface as *mut u8).add(y * ld.pitch as usize) as *mut u16, ld.width as usize);
                f(y, row);
            }
            com!(src, Unlock(ld.surface));
            if !t.sys_tex.is_null() {
                let hr = com!(t.tex, Load(t.sys_tex));
                if hr < 0 {
                    return Err(hr);
                }
            }
            if t.handle == 0 {
                let hr = com!(t.tex, GetHandle(dev, &mut t.handle));
                if hr < 0 {
                    t.handle = 0;
                    return Err(hr);
                }
            }
        }
        Ok(())
    }

    /// Creates the palette for 8-bit palettized textures (8-bit RGB per entry). Call once,
    /// before creating textures; a no-op for RGB texture formats.
    pub fn set_texture_palette(&mut self, rgb: &[[u8; 3]; 256]) -> HRESULT {
        if !self.tex_format.is_some_and(|f| f.pal8()) || !self.tex_palette.is_null() {
            return 0;
        }
        let mut e = [[0u8; 4]; 256];
        for (d, s) in e.iter_mut().zip(rgb) {
            *d = [s[0], s[1], s[2], 0];
        }
        let hr = unsafe { dd_create_palette(self.dd, &mut e, &mut self.tex_palette) };
        chk("IDirectDraw2::CreatePalette(8-bit texture palette)", hr);
        hr
    }

    /// Fills an 8-bit palettized texture: `f(y, row)` writes each row of indices.
    pub fn fill_texture8(&mut self, id: TexId, mut f: impl FnMut(usize, &mut [u8])) -> Result<(), HRESULT> {
        let dev = self.dev;
        let t = self.textures.get_mut(id.0 as usize).ok_or(E_FAIL)?;
        if t.tex.is_null() {
            return Err(E_FAIL);
        }
        unsafe {
            let src = if t.sys_surf.is_null() { t.surf } else { t.sys_surf };
            let mut ld = DDSURFACEDESC::new();
            let hr = com!(src, Lock(null_mut(), &mut ld, DDLOCK_WAIT, null_mut()));
            if hr < 0 {
                return Err(hr);
            }
            for y in 0..ld.height as usize {
                let row = core::slice::from_raw_parts_mut((ld.surface as *mut u8).add(y * ld.pitch as usize), ld.width as usize);
                f(y, row);
            }
            com!(src, Unlock(ld.surface));
            if !t.sys_tex.is_null() {
                let hr = com!(t.tex, Load(t.sys_tex));
                if hr < 0 {
                    return Err(hr);
                }
            }
            if t.handle == 0 {
                let hr = com!(t.tex, GetHandle(dev, &mut t.handle));
                if hr < 0 {
                    t.handle = 0;
                    return Err(hr);
                }
            }
        }
        Ok(())
    }

    /// Sets a source colour key (texel value drawn transparent with COLORKEYENABLE) on
    /// both copies of a texture.
    /// Sets (`Some`) or removes (`None`) a texture's source colour key.
    pub fn set_texture_color_key(&mut self, id: TexId, key: Option<u32>) -> HRESULT {
        let Some(t) = self.textures.get(id.0 as usize) else { return E_FAIL };
        let mut ck = key.map(|k| DDCOLORKEY { low: k, high: k });
        let p = ck.as_mut().map_or(null_mut(), |c| c as *mut DDCOLORKEY);
        unsafe {
            // HAL: key the system copy only; Load copies it to the video-memory copy.
            let target = if t.sys_surf.is_null() { t.surf } else { t.sys_surf };
            if target.is_null() { E_FAIL } else { com!(target, SetColorKey(DDCKEY_SRCBLT, p)) }
        }
    }

    /// Releases a texture's surfaces; its id stays allocated but unusable.
    pub fn destroy_texture(&mut self, id: TexId) {
        if let Some(t) = self.textures.get_mut(id.0 as usize) {
            unsafe { t.release_all() };
        }
    }

    pub fn set_render_state(&mut self, rs: u32, v: u32) -> HRESULT {
        unsafe { com!(self.dev, SetRenderState(rs, v)) }
    }

    /// (total, free) bytes of texture memory (`GetAvailableVidMem(DDSCAPS_TEXTURE)`).
    pub fn texture_mem(&self) -> Option<(u32, u32)> {
        let (mut total, mut free) = (0u32, 0u32);
        let mut c = DDSCAPS { caps: DDSCAPS_TEXTURE };
        let hr = unsafe { com!(self.dd, GetAvailableVidMem(&mut c, &mut total, &mut free)) };
        if hr >= 0 { Some((total, free)) } else { None }
    }

    /// Video memory, total and free (some HALs, the NV1's, report 0 for the texture
    /// query above).
    pub fn video_mem(&self) -> Option<(u32, u32)> {
        let (mut total, mut free) = (0u32, 0u32);
        let mut c = DDSCAPS { caps: DDSCAPS_VIDEOMEMORY };
        let hr = unsafe { com!(self.dd, GetAvailableVidMem(&mut c, &mut total, &mut free)) };
        if hr >= 0 { Some((total, free)) } else { None }
    }

    /// Appends pre-transformed triangles (`v.len()` a multiple of 3) to the current batch.
    /// The batch is drawn when the texture changes, when it is full, and at `end_scene`,
    /// so consecutive calls with the same texture become one DrawPrimitive. The caller
    /// keeps vertices on screen (DrawPrimitive runs with DONOTCLIP). Allocation-free.
    pub fn push_tl(&mut self, tex: Option<TexId>, v: &[D3DTLVERTEX]) {
        if !self.in_scene {
            return;
        }
        let th = tex.and_then(|t| self.textures.get(t.0 as usize)).map_or(0, |t| t.handle);
        if th != self.cur_tex {
            self.flush();
            unsafe { com!(self.dev, SetRenderState(D3DRENDERSTATE_TEXTUREHANDLE, th)) };
            self.cur_tex = th;
        }
        for tri in v.chunks_exact(3) {
            if self.tl.len() - self.tl_start + 3 > D3DMAXNUMVERTICES || self.tl.len() + 3 > TL_FRAME_CAP {
                self.flush();
            }
            self.tl.extend(tri.iter().map(|&v| TlV(v)));
            self.stats.tris_in += 1;
        }
    }

    /// Draws the pending batch now.
    pub fn end_batch(&mut self) {
        self.flush();
    }

    /// Switches ALPHABLENDENABLE (ending the current batch if it changes).
    pub fn set_alpha_blend(&mut self, on: bool) {
        if on != self.blend_on {
            self.flush();
            unsafe { com!(self.dev, SetRenderState(D3DRENDERSTATE_ALPHABLENDENABLE, on as u32)) };
            self.blend_on = on;
        }
    }

    /// Switches COLORKEYENABLE (ending the current batch if it changes). NVIDIA's NV1 HAL
    /// draws keyed faces with an unlit quad class (the NV1 can't cut out and beta-light in
    /// one patch), so keying must only be on for faces whose texture actually has holes.
    pub fn set_color_key(&mut self, on: bool) {
        if on != self.key_on {
            self.flush();
            unsafe { com!(self.dev, SetRenderState(D3DRENDERSTATE_COLORKEYENABLE, on as u32)) };
            self.key_on = on;
        }
    }

    /// The back buffer's RGB channel masks (e.g. `0x7c00, 0x3e0, 0x1f` on the NV1), for
    /// software drawing into [`Self::lock_back`].
    pub fn back_masks(&self) -> (u32, u32, u32) {
        (self.screen_pf.r_mask, self.screen_pf.g_mask, self.screen_pf.b_mask)
    }

    /// Locks the back buffer for CPU drawing: (pointer, pitch in bytes, bits per pixel).
    /// Call between `end_scene` and `present`, and pair with [`Self::unlock_back`].
    pub fn lock_back(&mut self) -> Option<(*mut u8, usize, u32)> {
        if !self.shadow.is_empty() {
            self.back_pitch = self.width as usize * (self.bpp as usize / 8);
            return Some((self.shadow.as_mut_ptr(), self.back_pitch, self.bpp));
        }
        unsafe {
            let mut sd = DDSURFACEDESC::new();
            let hr = com!(self.back, Lock(null_mut(), &mut sd, DDLOCK_WAIT, null_mut()));
            if hr < 0 {
                self.note_err(hr);
                return None;
            }
            self.back_pitch = sd.pitch as usize;
            Some((sd.surface as *mut u8, sd.pitch as usize, sd.pf.bit_count))
        }
    }

    pub fn unlock_back(&mut self, p: *mut u8) {
        if crate::record::active() {
            // The frame as shown, for the video (`/record`).
            crate::record::frame(p, self.back_pitch, self.width, self.height, self.bpp, self.back_masks());
        }
        self.unlock_back_quiet(p);
    }

    /// `unlock_back` without handing the frame to the recorder (`/cga`'s second pass).
    fn unlock_back_quiet(&mut self, p: *mut u8) {
        if !self.shadow.is_empty() {
            // The composed frame into video memory, 8 bytes a store.
            unsafe {
                let mut sd = DDSURFACEDESC::new();
                let hr = com!(self.back, Lock(null_mut(), &mut sd, DDLOCK_WAIT, null_mut()));
                if hr < 0 {
                    self.note_err(hr);
                    return;
                }
                let row = self.back_pitch;
                let h = (self.height as usize).min(sd.height as usize);
                for y in 0..h {
                    let dst = (sd.surface as *mut u8).add(y * sd.pitch as usize);
                    let src = self.shadow.as_ptr().add(y * row);
                    crate::fly::copy_qwords(dst, src, row / 8);
                    for k in row & !7..row {
                        *dst.add(k) = *src.add(k);
                    }
                }
                com!(self.back, Unlock(sd.surface));
            }
            return;
        }
        unsafe { com!(self.back, Unlock(p as *mut c_void)) };
    }

    /// Software rendering only: compose frames in system memory (see `shadow`).
    pub fn enable_shadow(&mut self) -> bool {
        if !self.soft || (self.bpp != 8 && self.bpp != 16) {
            return false;
        }
        self.shadow = vec![0u8; self.width as usize * self.height as usize * (self.bpp as usize / 8)];
        true
    }

    /// The 8-bit screen's current colours (`set_screen_palette`).
    pub fn screen_rgb(&self) -> &[[u8; 3]; 256] {
        &self.screen_rgb
    }

    /// Clears target (+Z) and starts the scene.
    pub fn begin_frame(&mut self) -> bool {
        unsafe {
            if com!(self.primary, IsLost()) == DDERR_SURFACELOST {
                self.stats.surfaces_lost += 1;
                let hr = com!(self.primary, Restore());
                if hr < 0 {
                    return false;
                }
                if !self.zbuf.is_null() {
                    com!(self.zbuf, Restore());
                }
                for t in &self.textures {
                    if !t.sys_surf.is_null() && !t.surf.is_null() {
                        com!(t.surf, Restore());
                        self.textures_lost = true;
                    }
                }
            }
            if self.soft {
                // The caller draws the whole frame through lock_back: no clear, no scene.
                return true;
            }
            // Target: DirectDraw colour fill (the DX5 RGB/Ramp rasterisers clear to a wrong
            // colour from the background material in 16 bpp; the HAL is fine either way).
            let rows = self.clear_rows.map_or(self.height, |r| r.min(self.height)) as i32;
            if self.clear_target {
                let mut fx: DDBLTFX = core::mem::zeroed();
                fx.size = core::mem::size_of::<DDBLTFX>() as u32;
                fx.fill_color = self.clear_pixel;
                let mut dst = RECT { left: 0, top: 0, right: self.width as i32, bottom: rows };
                let hr = com!(self.back, Blt(&mut dst, null_mut(), null_mut(), DDBLT_COLORFILL | DDBLT_WAIT, &mut fx));
                if hr < 0 {
                    self.note_err(hr);
                }
            }
            if !self.zbuf.is_null() {
                let mut r = D3DRECT { x1: 0, y1: 0, x2: self.width as i32, y2: rows };
                let hr = com!(self.viewport, Clear(1, &mut r, D3DCLEAR_ZBUFFER));
                if hr < 0 {
                    self.note_err(hr);
                }
            }
            let hr = com!(self.dev, BeginScene());
            if hr < 0 {
                self.note_err(hr);
                return false;
            }
            self.in_scene = true;
            self.cur_tex = u32::MAX;
            self.tl.clear();
            self.tl_start = 0;
            true
        }
    }

    pub fn end_scene(&mut self) {
        if self.in_scene {
            self.flush();
            let hr = unsafe { com!(self.dev, EndScene()) };
            if hr < 0 {
                self.note_err(hr);
            }
            self.in_scene = false;
        }
    }

    /// EndScene (if needed) + Flip.
    pub fn present(&mut self) {
        self.end_scene();
        if unsafe { CGA } && self.bpp == 16 {
            if let Some((p, pitch, _)) = self.lock_back() {
                cga_filter(p, pitch, self.width, self.height, self.back_masks());
                self.unlock_back_quiet(p);
            }
        }
        unsafe {
            let mut hr = com!(self.primary, Flip(null_mut(), DDFLIP_WAIT));
            if hr == DDERR_SURFACELOST {
                self.stats.surfaces_lost += 1;
                com!(self.primary, Restore());
                hr = com!(self.primary, Flip(null_mut(), DDFLIP_WAIT));
            }
            if hr < 0 {
                self.stats.flip_errors += 1;
                self.note_err(hr);
            }
        }
        self.stats.frames += 1;
    }

    fn note_err(&mut self, hr: HRESULT) {
        if self.stats.last_err != hr {
            log!("  frame {}: error {}", self.stats.frames, Hr(hr));
        }
        self.stats.last_err = hr;
    }

    fn set_texture(&mut self, tex: Option<TexId>) {
        let h = tex.and_then(|t| self.textures.get(t.0 as usize)).map_or(0, |t| t.handle);
        if h != self.cur_tex {
            unsafe { com!(self.dev, SetRenderState(D3DRENDERSTATE_TEXTUREHANDLE, h)) };
            self.cur_tex = h;
        }
    }

    fn flush(&mut self) {
        let n = (self.tl.len() - self.tl_start) as u32;
        if n == 0 {
            return;
        }
        let hr = unsafe {
            com!(self.dev, DrawPrimitive(D3DPT_TRIANGLELIST, D3DVT_TLVERTEX, self.tl.as_mut_ptr().add(self.tl_start) as *mut c_void, n,
                D3DDP_DONOTCLIP | D3DDP_WAIT))
        };
        self.stats.draw_calls += 1;
        if hr < 0 {
            self.stats.draw_errors += 1;
            self.note_err(hr);
        }
        self.stats.tris_out += n / 3;
        if self.tl.len() + D3DMAXNUMVERTICES > TL_FRAME_CAP {
            // frame buffer exhausted: start over (only after a full frame's worth of vertices)
            self.tl.clear();
        }
        self.tl_start = self.tl.len();
    }

    /// Reads the back buffer as 24-bit RGB rows (top-down). Call after end_scene,
    /// before present.
    pub fn read_back_buffer(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        if !self.shadow.is_empty() {
            // The composed frame is in system memory already.
            let (w, h, bytes) = (self.width as usize, self.height as usize, self.bpp as usize / 8);
            let mut out = vec![0u8; w * h * 3];
            for (i, px) in self.shadow[..w * h * bytes].chunks_exact(bytes).enumerate() {
                let c = if bytes == 1 { self.screen_rgb[px[0] as usize] } else { unpack(&self.screen_pf, u32::from(u16::from_le_bytes([px[0], px[1]]))) };
                out[i * 3..i * 3 + 3].copy_from_slice(&c);
            }
            return Ok((self.width, self.height, out));
        }
        unsafe {
            let mut sd = DDSURFACEDESC::new();
            let hr = com!(self.back, Lock(null_mut(), &mut sd, DDLOCK_WAIT, null_mut()));
            if !chk("back buffer Lock", hr) {
                return Err(String::from("lock"));
            }
            let (w, h) = (sd.width, sd.height);
            let bpp = sd.pf.bit_count;
            let mut out = vec![0u8; (w * h * 3) as usize];
            for y in 0..h as usize {
                let row = (sd.surface as *const u8).add(y * sd.pitch as usize);
                for x in 0..w as usize {
                    let p = match bpp {
                        16 => *(row.add(x * 2) as *const u16) as u32,
                        24 => *row.add(x * 3) as u32 | (*row.add(x * 3 + 1) as u32) << 8 | (*row.add(x * 3 + 2) as u32) << 16,
                        32 => *(row.add(x * 4) as *const u32),
                        _ => *row.add(x) as u32,
                    };
                    let c = if bpp == 8 { self.screen_rgb[p as usize & 255] } else { unpack(&sd.pf, p) };
                    let o = (y * w as usize + x) * 3;
                    out[o..o + 3].copy_from_slice(&c);
                }
            }
            let hr = com!(self.back, Unlock(sd.surface));
            chk("back buffer Unlock", hr);
            log!("  back buffer read: {}x{} {} pitch {}", w, h, pf_string(&sd.pf), sd.pitch);
            Ok((w, h, out))
        }
    }

    /// Releases everything and gives the desktop back. Safe to call twice.
    pub fn shutdown(&mut self) {
        unsafe {
            if self.in_scene && !self.dev.is_null() {
                com!(self.dev, EndScene());
                self.in_scene = false;
            }
            for t in self.textures.iter_mut() {
                t.release_all();
            }
            self.textures.clear();
            release_raw(&mut self.tex_palette);
            release_raw(&mut self.screen_palette);
            release(&mut self.sys_frame);
            release(&mut self.bg_material);
            if !self.viewport.is_null() && !self.dev.is_null() {
                com!(self.dev, DeleteViewport(self.viewport));
            }
            release(&mut self.viewport);
            release(&mut self.dev);
            release(&mut self.zbuf);
            release(&mut self.back);
            release(&mut self.primary);
            if !self.dd.is_null() {
                if self.mode_set {
                    chk("RestoreDisplayMode", com!(self.dd, RestoreDisplayMode()));
                    self.mode_set = false;
                }
                if self.fullscreen {
                    chk("SetCooperativeLevel(NORMAL)", com!(self.dd, SetCooperativeLevel(self.hwnd, DDSCL_NORMAL)));
                    self.fullscreen = false;
                }
            }
            release(&mut self.d3d);
            release(&mut self.dd);
            set_fpu_cw(0x027F);
        }
    }
}

impl Drop for D3dBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl TriangleSink for D3dBackend {
    fn viewport_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn draw_triangles(&mut self, tex: Option<TexId>, space: Space, verts: &[Vertex]) {
        if !self.in_scene {
            return;
        }
        let th = tex.and_then(|t| self.textures.get(t.0 as usize)).map_or(0, |t| t.handle);
        if th != self.cur_tex {
            self.flush(); // texture change ends the batch
            self.set_texture(tex);
        }
        let (w, h) = (self.width as f32, self.height as f32);
        let mut poly: Vec<CV> = Vec::with_capacity(12);
        let mut tmp: Vec<CV> = Vec::with_capacity(12);
        for tri in verts.chunks_exact(3) {
            self.stats.tris_in += 1;
            poly.clear();
            for v in tri {
                poly.push(CV::from_vertex(v, space));
            }
            match space {
                Space::Clip => {
                    // planes as dot products >= 0
                    for p in 0..6 {
                        clip_poly(&mut poly, &mut tmp, |c: &CV| match p {
                            0 => c.a[3] + c.a[0], // x >= -w
                            1 => c.a[3] - c.a[0], // x <= w
                            2 => c.a[3] + c.a[1], // y >= -w
                            3 => c.a[3] - c.a[1], // y <= w
                            4 => c.a[2],          // z >= 0
                            _ => c.a[3] - c.a[2], // z <= w
                        });
                        if poly.len() < 3 {
                            break;
                        }
                    }
                }
                Space::Screen => {
                    for p in 0..4 {
                        clip_poly(&mut poly, &mut tmp, |c: &CV| match p {
                            0 => c.a[0],
                            1 => w - c.a[0],
                            2 => c.a[1],
                            _ => h - c.a[1],
                        });
                        if poly.len() < 3 {
                            break;
                        }
                    }
                }
            }
            if poly.len() < 3 {
                continue;
            }
            if self.tl.len() - self.tl_start + (poly.len() - 2) * 3 > D3DMAXNUMVERTICES - 4 || self.tl.len() + 96 > TL_FRAME_CAP {
                self.flush();
            }
            let to_tl = |c: &CV| -> D3DTLVERTEX {
                let (sx, sy, sz, rhw, u, v) = match space {
                    Space::Clip => {
                        let iw = 1.0 / c.a[3].max(1e-6);
                        ((c.a[0] * iw + 1.0) * 0.5 * w, (1.0 - c.a[1] * iw) * 0.5 * h, c.a[2] * iw, iw, c.a[4], c.a[5])
                    }
                    Space::Screen => {
                        let iw = 1.0 / c.a[3];
                        (c.a[0], c.a[1], c.a[2], c.a[3], c.a[4] * iw, c.a[5] * iw)
                    }
                };
                let q = |f: f32| -> u32 { (f.max(0.0).min(1.0) * 255.0 + 0.5) as u32 };
                D3DTLVERTEX {
                    sx: sx.max(0.0).min(w),
                    sy: sy.max(0.0).min(h),
                    sz: sz.max(0.0).min(1.0),
                    rhw,
                    color: q(c.a[9]) << 24 | q(c.a[6]) << 16 | q(c.a[7]) << 8 | q(c.a[8]),
                    specular: 0,
                    tu: u,
                    tv: v,
                }
            };
            let v0 = to_tl(&poly[0]);
            for i in 1..poly.len() - 1 {
                self.tl.push(TlV(v0));
                self.tl.push(TlV(to_tl(&poly[i])));
                self.tl.push(TlV(to_tl(&poly[i + 1])));
            }
        }
        self.flush();
    }
}

/// Clip vertex: 10 linearly-interpolated attributes.
/// Clip space: x y z w u v r g b a. Screen space: x y z rhw u*rhw v*rhw r g b a
/// (perspective-correct UV interpolation along clipped screen edges).
#[derive(Clone, Copy)]
struct CV {
    a: [f32; 10],
}

impl CV {
    fn from_vertex(v: &Vertex, space: Space) -> CV {
        let c = v.rgba;
        let f = |s: u32| ((c >> s) & 0xFF) as f32 * (1.0 / 255.0);
        let (r, g, b, a) = (f(16), f(8), f(0), f(24));
        match space {
            Space::Clip => CV { a: [v.x, v.y, v.z, v.w, v.u, v.v, r, g, b, a] },
            Space::Screen => {
                let rhw = if v.w > 1e-6 { 1.0 / v.w } else { 1.0 };
                CV { a: [v.x, v.y, v.z, rhw, v.u * rhw, v.v * rhw, r, g, b, a] }
            }
        }
    }
}

/// Sutherland-Hodgman against one plane (`d(v) >= 0` is inside).
fn clip_poly(poly: &mut Vec<CV>, tmp: &mut Vec<CV>, d: impl Fn(&CV) -> f32) {
    tmp.clear();
    let n = poly.len();
    for i in 0..n {
        let a = &poly[i];
        let b = &poly[(i + 1) % n];
        let (da, db) = (d(a), d(b));
        if da >= 0.0 {
            tmp.push(*a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let mut c = CV { a: [0.0; 10] };
            for k in 0..10 {
                c.a[k] = a.a[k] + (b.a[k] - a.a[k]) * t;
            }
            tmp.push(c);
        }
    }
    core::mem::swap(poly, tmp);
}

pub fn fpu_cw() -> u16 {
    let mut cw = 0u16;
    unsafe { core::arch::asm!("fnstcw word ptr [{}]", in(reg) &mut cw as *mut u16) };
    cw
}

pub fn set_fpu_cw(cw: u16) {
    unsafe { core::arch::asm!("fldcw word ptr [{}]", in(reg) &cw as *const u16) };
}
