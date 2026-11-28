//! `ASCENT95.EXE /d3dprobe`: DirectDraw + Direct3D (DX5) capability probe and
//! fullscreen render test. Everything goes to RESULT.TXT; the back buffer of the last
//! frame goes to D3DSHOT.BMP. A watchdog thread ends the process after 30 s whatever
//! happens, and every failure path restores the desktop before writing the log.
//!
//! Options (after /d3dprobe): /dev:hal|rgb|mmx|ramp  force a device type
//!                            /res:WxH                try this mode first
//!                            /secs:N                 render time (default 5, max 20)
//!                            /noz                    don't create a Z buffer
//!                            /linear                 bilinear texture filtering
//!                            /bpp:32                 skip 16 bpp (tests the 32-bit fallback)
//!                            /hangtest               hang in fullscreen after init (tests the watchdog)

use crate::dx::*;
use crate::gfx_d3d::*;
use crate::win32::*;
use crate::{exe_dir, path_in, read_file, write_file};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::fmt::Write;
use core::ptr::{null, null_mut};

static mut QUIT: bool = false;
static mut EMERGENCY_DD: *mut IDirectDraw2 = null_mut();
static mut EMERGENCY_HWND: HWND = null_mut();

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN if w == VK_ESCAPE => {
            QUIT = true;
            0
        }
        WM_SETCURSOR => {
            SetCursor(null_mut());
            1
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = core::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DESTROY => {
            QUIT = true;
            0
        }
        _ => DefWindowProcA(hwnd, msg, w, l),
    }
}

/// Panic path: give the desktop back (the log was already flushed).
fn emergency_restore() {
    unsafe {
        let dd = EMERGENCY_DD;
        if !dd.is_null() {
            com!(dd, RestoreDisplayMode());
            com!(dd, SetCooperativeLevel(EMERGENCY_HWND, DDSCL_NORMAL));
            crate::rt::log_str("panic cleanup: RestoreDisplayMode + SetCooperativeLevel(NORMAL) called");
        }
    }
}

struct Opts {
    force: Option<DevKind>,
    res: Option<(u32, u32)>,
    secs: u32,
    want_z: bool,
    bilinear: bool,
    bpps: Vec<u32>,
    hang: bool,
    mode_only: bool,
}

fn parse_opts(cmdline: &[u8]) -> Opts {
    let mut o = Opts { force: None, res: None, secs: 5, want_z: true, bilinear: false, bpps: vec![16, 32], hang: false, mode_only: false };
    let s = core::str::from_utf8(cmdline).unwrap_or("");
    for t in s.split(|c| c == ' ' || c == '\t') {
        let t = t.to_ascii_lowercase();
        let t = t.trim_start_matches(|c| c == '/' || c == '-');
        if let Some(d) = t.strip_prefix("dev:") {
            o.force = match d {
                "hal" => Some(DevKind::Hal),
                "rgb" => Some(DevKind::Rgb),
                "mmx" => Some(DevKind::Mmx),
                "ramp" => Some(DevKind::Ramp),
                _ => None,
            };
        } else if let Some(r) = t.strip_prefix("res:") {
            let mut it = r.split('x');
            if let (Some(Ok(w)), Some(Ok(h))) = (it.next().map(|x| x.parse::<u32>()), it.next().map(|x| x.parse::<u32>())) {
                o.res = Some((w, h));
            }
        } else if let Some(n) = t.strip_prefix("secs:") {
            o.secs = n.parse::<u32>().unwrap_or(5).clamp(1, 20);
        } else if t == "noz" {
            o.want_z = false;
        } else if t == "hangtest" {
            o.hang = true;
        } else if t == "modeonly" {
            o.mode_only = true;
        } else if t == "bpp:32" {
            o.bpps = vec![32];
        } else if t == "linear" {
            o.bilinear = true;
        }
    }
    o
}

// ------------------------------------------------------------------ caps dumping

fn flags(v: u32, names: &[(u32, &str)]) -> String {
    let mut s = String::new();
    let mut rest = v;
    for &(b, n) in names {
        if v & b != 0 {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(n);
            rest &= !b;
        }
    }
    if rest != 0 {
        let _ = write!(s, "{}+{:#x}", if s.is_empty() { "" } else { " " }, rest);
    }
    if s.is_empty() {
        s.push('-');
    }
    s
}

const DEVCAPS: &[(u32, &str)] = &[(0x1, "FLOATTLVERTEX"), (0x2, "SORTINCREASINGZ"), (0x4, "SORTDECREASINGZ"), (0x8, "SORTEXACT"),
    (0x10, "EXECUTESYSTEMMEMORY"), (0x20, "EXECUTEVIDEOMEMORY"), (0x40, "TLVERTEXSYSTEMMEMORY"), (0x80, "TLVERTEXVIDEOMEMORY"),
    (0x100, "TEXTURESYSTEMMEMORY"), (0x200, "TEXTUREVIDEOMEMORY"), (0x400, "DRAWPRIMTLVERTEX"), (0x800, "CANRENDERAFTERFLIP"),
    (0x1000, "TEXTURENONLOCALVIDMEM")];
const BITDEPTHS: &[(u32, &str)] = &[(0x4000, "1"), (0x2000, "2"), (0x1000, "4"), (0x800, "8"), (0x400, "16"), (0x200, "24"), (0x100, "32")];
const MISC: &[(u32, &str)] = &[(0x1, "MASKPLANES"), (0x2, "MASKZ"), (0x4, "LINEPATTERNREP"), (0x8, "CONFORMANT"), (0x10, "CULLNONE"),
    (0x20, "CULLCW"), (0x40, "CULLCCW")];
const RASTER: &[(u32, &str)] = &[(0x1, "DITHER"), (0x2, "ROP2"), (0x4, "XOR"), (0x8, "PAT"), (0x10, "ZTEST"), (0x20, "SUBPIXEL"),
    (0x40, "SUBPIXELX"), (0x80, "FOGVERTEX"), (0x100, "FOGTABLE"), (0x200, "STIPPLE"), (0x400, "ANTIALIASSORTDEPENDENT"),
    (0x800, "ANTIALIASSORTINDEPENDENT"), (0x1000, "ANTIALIASEDGES"), (0x2000, "MIPMAPLODBIAS"), (0x4000, "ZBIAS"),
    (0x8000, "ZBUFFERLESSHSR"), (0x10000, "FOGRANGE"), (0x20000, "ANISOTROPY")];
const CMP: &[(u32, &str)] = &[(0x1, "NEVER"), (0x2, "LESS"), (0x4, "EQUAL"), (0x8, "LESSEQUAL"), (0x10, "GREATER"), (0x20, "NOTEQUAL"),
    (0x40, "GREATEREQUAL"), (0x80, "ALWAYS")];
const BLEND: &[(u32, &str)] = &[(0x1, "ZERO"), (0x2, "ONE"), (0x4, "SRCCOLOR"), (0x8, "INVSRCCOLOR"), (0x10, "SRCALPHA"),
    (0x20, "INVSRCALPHA"), (0x40, "DESTALPHA"), (0x80, "INVDESTALPHA"), (0x100, "DESTCOLOR"), (0x200, "INVDESTCOLOR"),
    (0x400, "SRCALPHASAT"), (0x800, "BOTHSRCALPHA"), (0x1000, "BOTHINVSRCALPHA")];
const SHADE: &[(u32, &str)] = &[(0x1, "COLORFLATMONO"), (0x2, "COLORFLATRGB"), (0x4, "COLORGOURAUDMONO"), (0x8, "COLORGOURAUDRGB"),
    (0x10, "COLORPHONGMONO"), (0x20, "COLORPHONGRGB"), (0x40, "SPECULARFLATMONO"), (0x80, "SPECULARFLATRGB"),
    (0x100, "SPECULARGOURAUDMONO"), (0x200, "SPECULARGOURAUDRGB"), (0x400, "SPECULARPHONGMONO"), (0x800, "SPECULARPHONGRGB"),
    (0x1000, "ALPHAFLATBLEND"), (0x2000, "ALPHAFLATSTIPPLED"), (0x4000, "ALPHAGOURAUDBLEND"), (0x8000, "ALPHAGOURAUDSTIPPLED"),
    (0x10000, "ALPHAPHONGBLEND"), (0x20000, "ALPHAPHONGSTIPPLED"), (0x40000, "FOGFLAT"), (0x80000, "FOGGOURAUD"), (0x100000, "FOGPHONG")];
const TEXCAPS: &[(u32, &str)] = &[(0x1, "PERSPECTIVE"), (0x2, "POW2"), (0x4, "ALPHA"), (0x8, "TRANSPARENCY"), (0x10, "BORDER"),
    (0x20, "SQUAREONLY")];
const FILTER: &[(u32, &str)] = &[(0x1, "NEAREST"), (0x2, "LINEAR"), (0x4, "MIPNEAREST"), (0x8, "MIPLINEAR"), (0x10, "LINEARMIPNEAREST"),
    (0x20, "LINEARMIPLINEAR")];
const TBLEND: &[(u32, &str)] = &[(0x1, "DECAL"), (0x2, "MODULATE"), (0x4, "DECALALPHA"), (0x8, "MODULATEALPHA"), (0x10, "DECALMASK"),
    (0x20, "MODULATEMASK"), (0x40, "COPY"), (0x80, "ADD")];
const TADDR: &[(u32, &str)] = &[(0x1, "WRAP"), (0x2, "MIRROR"), (0x4, "CLAMP"), (0x8, "BORDER"), (0x10, "INDEPENDENTUV")];
const DDCAPS1: &[(u32, &str)] = &[(0x1, "3D"), (0x2, "ALIGNBOUNDARYDEST"), (0x4, "ALIGNSIZEDEST"), (0x8, "ALIGNBOUNDARYSRC"),
    (0x10, "ALIGNSIZESRC"), (0x20, "ALIGNSTRIDE"), (0x40, "BLT"), (0x80, "BLTQUEUE"), (0x100, "BLTFOURCC"), (0x200, "BLTSTRETCH"),
    (0x400, "GDI"), (0x800, "OVERLAY"), (0x1000, "OVERLAYCANTCLIP"), (0x2000, "OVERLAYFOURCC"), (0x4000, "OVERLAYSTRETCH"),
    (0x8000, "PALETTE"), (0x10000, "PALETTEVSYNC"), (0x20000, "READSCANLINE"), (0x40000, "STEREOVIEW"), (0x80000, "VBI"),
    (0x100000, "ZBLTS"), (0x200000, "ZOVERLAYS"), (0x400000, "COLORKEY"), (0x800000, "ALPHA"), (0x1000000, "COLORKEYHWASSIST"),
    (0x2000000, "NOHARDWARE"), (0x4000000, "BLTCOLORFILL"), (0x8000000, "BANKSWITCHED"), (0x10000000, "BLTDEPTHFILL"),
    (0x20000000, "CANCLIP"), (0x40000000, "CANCLIPSTRETCHED"), (0x80000000, "CANBLTSYSMEM")];

fn dump_desc(label: &str, d: &D3DDEVICEDESC) {
    log!("    [{}] dwSize={} flags={:#x} colormodel={} ({})", label, d.size, d.flags, d.color_model,
        match d.color_model { 0 => "none", 1 => "MONO/ramp", 2 => "RGB", 3 => "MONO|RGB", _ => "?" });
    if d.color_model == 0 {
        return;
    }
    log!("      devcaps: {}", flags(d.dev_caps, DEVCAPS));
    log!("      render depths: {}  Z depths: {}  clipping={} maxbuf={} maxvtx={}", flags(d.device_render_bit_depth, BITDEPTHS),
        flags(d.device_z_buffer_bit_depth, BITDEPTHS), d.clipping, d.max_buffer_size, d.max_vertex_count);
    let t = &d.tri_caps;
    log!("      tri misc: {}", flags(t.misc_caps, MISC));
    log!("      tri raster: {}", flags(t.raster_caps, RASTER));
    log!("      tri zcmp: {}", flags(t.z_cmp_caps, CMP));
    log!("      tri srcblend: {}", flags(t.src_blend_caps, BLEND));
    log!("      tri dstblend: {}", flags(t.dest_blend_caps, BLEND));
    log!("      tri alphacmp: {}", flags(t.alpha_cmp_caps, CMP));
    log!("      tri shade: {}", flags(t.shade_caps, SHADE));
    log!("      tri texture: {}", flags(t.texture_caps, TEXCAPS));
    log!("      tri filter: {}", flags(t.texture_filter_caps, FILTER));
    log!("      tri texblend: {}", flags(t.texture_blend_caps, TBLEND));
    log!("      tri texaddress: {}", flags(t.texture_address_caps, TADDR));
    if d.size >= D3DDEVICEDESC_DX5_SIZE {
        log!("      texture size: min {}x{} max {}x{}", d.min_texture_width, d.min_texture_height, d.max_texture_width, d.max_texture_height);
    } else {
        log!("      texture size: not reported (pre-DX5 desc)");
    }
}

fn dump_devices(devs: &[DeviceInfo]) {
    log!("Direct3D devices: {}", devs.len());
    for (i, d) in devs.iter().enumerate() {
        log!("  #{} {} name=\"{}\" desc=\"{}\" guid={} hardware={}", i, d.kind.name(), d.name, d.desc, d.guid, d.is_hardware());
        if d.is_hardware() {
            dump_desc("HAL", &d.hal);
            log!("    [HEL] colormodel={} (emulation side of the hardware device)", d.hel.color_model);
        } else {
            dump_desc("HEL", &d.hel);
        }
    }
}

// ------------------------------------------------------------------ DLL versions

/// File version from the VS_FIXEDFILEINFO block (found by its signature).
fn file_version(path: &[u8]) -> Option<(u16, u16, u16, u16)> {
    let data = read_file(path).ok()?;
    let sig = [0xBDu8, 0x04, 0xEF, 0xFE];
    let i = data.windows(4).position(|w| w == sig)?;
    if i + 16 > data.len() {
        return None;
    }
    let rd = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let (ms, ls) = (rd(i + 8), rd(i + 12));
    Some(((ms >> 16) as u16, ms as u16, (ls >> 16) as u16, ls as u16))
}

fn log_dll(name: &str) {
    unsafe {
        let mut z = String::from(name);
        z.push('\0');
        let h = LoadLibraryA(z.as_ptr());
        if h.is_null() {
            log!("  {}: not loadable (GetLastError={})", name, GetLastError());
            return;
        }
        let mut path = [0u8; 260];
        let n = GetModuleFileNameA(h, path.as_mut_ptr(), 260) as usize;
        let p = &path[..n.min(259)];
        let mut pz = p.to_vec();
        pz.push(0);
        let v = file_version(&pz);
        let ver = match v {
            Some((a, b, c, d)) => alloc::format!("{}.{:02}.{:02}.{:04}", a, b, c, d),
            None => String::from("?"),
        };
        let dx = match v {
            Some((4, 3, _, _)) => " (DirectX 2/2a)",
            Some((4, 4, _, _)) => " (DirectX 3)",
            Some((4, 5, _, _)) => " (DirectX 5)",
            Some((4, 6, _, _)) => " (DirectX 6)",
            Some((4, 7, _, _)) => " (DirectX 7)",
            Some((4, 8, _, _)) => " (DirectX 8)",
            Some((4, 9, _, _)) => " (DirectX 9)",
            _ => "",
        };
        log!("  {}: {} version {}{}", name, core::str::from_utf8(p).unwrap_or("?"), ver, dx);
        FreeLibrary(h);
    }
}

// ------------------------------------------------------------------ DirectDraw enumeration

unsafe extern "system" fn dd_enum_cb(guid: *mut GUID, desc: *mut u8, name: *mut u8, _ctx: *mut c_void) -> BOOL {
    let g = if guid.is_null() { String::from("NULL (primary)") } else { alloc::format!("{}", *guid) };
    log!("  DirectDraw driver: guid={} desc=\"{}\" name=\"{}\"", g, cstr_to_string(desc), cstr_to_string(name));
    1
}

unsafe extern "system" fn mode_enum_cb(sd: *mut DDSURFACEDESC, ctx: *mut c_void) -> HRESULT {
    let v = &mut *(ctx as *mut Vec<(u32, u32, u32, u32)>);
    if !sd.is_null() {
        let s = &*sd;
        v.push((s.width, s.height, s.pf.bit_count, s.pf.g_mask));
    }
    DDENUMRET_OK
}

fn dump_ddcaps(label: &str, c: &[u32]) {
    use crate::dx::ddcaps_idx::*;
    log!("  DDCAPS {} (dwSize={}): caps={}", label, c[0], flags(c[CAPS], DDCAPS1));
    log!("    caps2={:#010x} ckeycaps={:#010x} fxcaps={:#010x} palcaps={:#010x} Zbltdepths={} vidmem total={} KB free={} KB",
        c[CAPS2], c[CKEY_CAPS], c[FX_CAPS], c[PAL_CAPS], flags(c[ZBUFFER_BIT_DEPTHS], BITDEPTHS), c[VIDMEM_TOTAL] / 1024, c[VIDMEM_FREE] / 1024);
}

// ------------------------------------------------------------------ test scene

fn tex_checker() -> Vec<u32> {
    let mut t = vec![0u32; 64 * 64];
    for y in 0..64 {
        for x in 0..64 {
            let c = if ((x / 8) ^ (y / 8)) & 1 == 0 { 0xFFF0F0F0 } else { 0xFF202880 };
            // red texel border so wrap seams show
            t[y * 64 + x] = if x == 0 || y == 0 { 0xFFE01010 } else { c };
        }
    }
    t
}

fn tex_brick() -> Vec<u32> {
    let mut t = vec![0u32; 64 * 64];
    for y in 0..64 {
        for x in 0..64 {
            let row = y / 16;
            let xo = if row & 1 == 0 { 0 } else { 16 };
            let mortar = y % 16 == 0 || (x + xo) % 32 == 0;
            let n = ((x * 7 + y * 13) % 5) as u32 * 6;
            t[y * 64 + x] = if mortar { 0xFFA0A0A0 } else { 0xFF000000 | (0xB0 + n) << 16 | (0x40 + n) << 8 | 0x20 };
        }
    }
    t
}

fn tex_gradient() -> Vec<u32> {
    let mut t = vec![0u32; 64 * 64];
    for y in 0..64u32 {
        for x in 0..64u32 {
            let stripe = x == y || x + 1 == y;
            t[(y * 64 + x) as usize] = if stripe { 0xFFFFFFFF } else { 0xFF000000 | (x * 4) << 16 | (y * 4) << 8 | 0x80 };
        }
    }
    t
}

fn x87_sin(x: f64) -> f64 {
    let mut v = x;
    unsafe { core::arch::asm!("fld qword ptr [{p}]", "fsin", "fstp qword ptr [{p}]", p = in(reg) &mut v as *mut f64) };
    v
}
fn x87_cos(x: f64) -> f64 {
    let mut v = x;
    unsafe { core::arch::asm!("fld qword ptr [{p}]", "fcos", "fstp qword ptr [{p}]", p = in(reg) &mut v as *mut f64) };
    v
}

/// View-space point -> clip space (90 degree horizontal FOV, near 0.5, far 100).
fn project(x: f32, y: f32, z: f32, aspect: f32) -> (f32, f32, f32, f32) {
    let (n, f) = (0.5f32, 100.0f32);
    (x, y * aspect, (z - n) * f / (f - n), z)
}

struct SceneTex {
    checker: Option<TexId>,
    brick: Option<TexId>,
    grad: Option<TexId>,
}

fn quad(out: &mut Vec<Vertex>, q: [Vertex; 4]) {
    out.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
}

fn draw_scene(b: &mut D3dBackend, tx: &SceneTex, t: f64) {
    let (w, h) = b.viewport_size();
    let (wf, hf) = (w as f32, h as f32);
    let aspect = wf / hf;
    let s = wf / 640.0;
    let mut v: Vec<Vertex> = Vec::with_capacity(32);
    let cv = |x: f32, y: f32, z: f32, u: f32, vv: f32, rgba: u32| {
        let (cx, cy, cz, cw) = project(x, y, z, aspect);
        Vertex { x: cx, y: cy, z: cz, w: cw, u, v: vv, rgba }
    };

    // 1. checker floor in perspective (clip space): shows perspective correction and the
    //    diagonal seam between its two triangles. UV 0..2 x 0..4 (wraps).
    quad(&mut v, [
        cv(-1.6, -1.0, 1.2, 0.0, 4.0, 0xFFFFFFFF),
        cv(1.9, -1.0, 1.2, 2.0, 4.0, 0xFFFFFFFF),
        cv(1.9, -1.0, 7.0, 2.0, 0.0, 0xFFFFFFFF),
        cv(-1.6, -1.0, 7.0, 0.0, 0.0, 0xFFFFFFFF),
    ]);
    b.draw_triangles(tx.checker, Space::Clip, &v);

    // 2. rotating brick wall (clip space), gouraud-lit corners; swings partly off the left
    //    edge, exercising the clipper.
    v.clear();
    let a = t * 0.9;
    let (sa, ca) = (x87_sin(a) as f32, x87_cos(a) as f32);
    let (cx, cy, cz, hs) = (-1.3f32, 0.55f32, 3.2f32, 0.75f32);
    let p = |dx: f32, dy: f32| (cx + dx * ca, cy + dy, cz + dx * sa);
    let c = [p(-hs, hs), p(hs, hs), p(hs, -hs), p(-hs, -hs)];
    quad(&mut v, [
        cv(c[0].0, c[0].1, c[0].2, 0.0, 0.0, 0xFFFFFFFF),
        cv(c[1].0, c[1].1, c[1].2, 2.0, 0.0, 0xFFFF6060),
        cv(c[2].0, c[2].1, c[2].2, 2.0, 2.0, 0xFF303030),
        cv(c[3].0, c[3].1, c[3].2, 0.0, 2.0, 0xFF60FF60),
    ]);
    b.draw_triangles(tx.brick, Space::Clip, &v);

    // 3. screen-space textured quad rotating in 2D, gouraud lit (affine: w = 1)
    v.clear();
    let (x0, y0, r) = (470.0 * s, 300.0 * s, 70.0 * s);
    let rot = t * 0.6;
    let sv = |k: f64, u: f32, vv: f32, rgba: u32| {
        let ang = rot + k * core::f64::consts::FRAC_PI_2;
        Vertex { x: x0 + r * x87_cos(ang) as f32, y: y0 + r * x87_sin(ang) as f32, z: 0.5, w: 1.0, u, v: vv, rgba }
    };
    quad(&mut v, [sv(0.0, 0.0, 0.0, 0xFFFFFFFF), sv(1.0, 1.0, 0.0, 0xFFFFFF80), sv(2.0, 1.0, 1.0, 0xFF4040FF), sv(3.0, 0.0, 1.0, 0xFF808080)]);
    b.draw_triangles(tx.grad, Space::Screen, &v);

    // 4. untextured gouraud quad (no texture handle)
    v.clear();
    let sq = |x: f32, y: f32, rgba: u32| Vertex { x: x * s, y: y * s, z: 0.5, w: 1.0, u: 0.0, v: 0.0, rgba };
    quad(&mut v, [sq(500.0, 30.0, 0xFFFF0000), sq(620.0, 30.0, 0xFF00FF00), sq(620.0, 130.0, 0xFF0000FF), sq(500.0, 130.0, 0xFFFFFFFF)]);
    b.draw_triangles(None, Space::Screen, &v);

    // 5. fronto-parallel checker reference, 1:1 texel mapping (128x128 px = 2x2 tiles)
    v.clear();
    let tq = |x: f32, y: f32, u: f32, vv: f32| Vertex { x: x * s, y: y * s, z: 0.5, w: 1.0, u, v: vv, rgba: 0xFFFFFFFF };
    quad(&mut v, [tq(330.0, 20.0, 0.0, 0.0), tq(458.0, 20.0, 2.0, 0.0), tq(458.0, 148.0, 2.0, 2.0), tq(330.0, 148.0, 0.0, 2.0)]);
    b.draw_triangles(tx.checker, Space::Screen, &v);
}

// ------------------------------------------------------------------ BMP

pub fn write_bmp(path: &[u8], w: u32, h: u32, rgb: &[u8]) -> bool {
    let row = ((w * 3 + 3) & !3) as usize;
    let size = 54 + row * h as usize;
    let mut f: Vec<u8> = Vec::with_capacity(size);
    let le32 = |f: &mut Vec<u8>, v: u32| f.extend_from_slice(&v.to_le_bytes());
    f.extend_from_slice(b"BM");
    le32(&mut f, size as u32);
    le32(&mut f, 0);
    le32(&mut f, 54);
    le32(&mut f, 40);
    le32(&mut f, w);
    le32(&mut f, h);
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&24u16.to_le_bytes());
    for v in [0u32, (row * h as usize) as u32, 2835, 2835, 0, 0] {
        le32(&mut f, v);
    }
    for y in (0..h as usize).rev() {
        let start = f.len();
        for x in 0..w as usize {
            let o = (y * w as usize + x) * 3;
            f.extend_from_slice(&[rgb[o + 2], rgb[o + 1], rgb[o]]);
        }
        while f.len() - start < row {
            f.push(0);
        }
    }
    write_file(path, &f)
}

// ------------------------------------------------------------------ main

fn qpc() -> i64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    c
}

pub fn run(cmdline: &[u8]) -> u32 {
    let opts = parse_opts(cmdline);
    let dir = exe_dir();
    log!("Ascent95 /d3dprobe {} (DirectDraw + Direct3D DX5 probe)", env!("CARGO_PKG_VERSION"));
    let v = unsafe { GetVersion() };
    log!("GetVersion={:#010x}: Windows {}.{} build {} ({})", v, v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0x7FFF,
        if v & 0x8000_0000 != 0 { "9x family" } else { "NT family" });
    log!("Options: device={} res={:?} bpp={:?} secs={} Z={} filter={}", opts.force.map_or("auto", |d| d.name()), opts.res, opts.bpps,
        opts.secs, opts.want_z, if opts.bilinear { "linear" } else { "nearest" });
    let wd = crate::rt::start_watchdog(30);
    log!("Watchdog thread (30 s): {}", if wd { "started" } else { "FAILED to start" });
    crate::rt::flush_log();

    let mut pass: Vec<(&str, bool)> = Vec::new();
    log!("DLLs:");
    for d in ["DDRAW.DLL", "D3DIM.DLL", "D3DHAL.DLL", "D3DHALF.DLL", "NVDD32.DLL"] {
        log_dll(d);
    }

    let Some(ddraw) = load_ddraw() else {
        pass.push(("ddraw", false));
        return finish(&pass);
    };
    unsafe {
        if let Some(e) = ddraw.enumerate {
            chk("DirectDrawEnumerateA", e(dd_enum_cb, null_mut()));
        }
    }
    let Some(create) = ddraw.create else {
        log!("GetProcAddress(DirectDrawCreate): NULL");
        pass.push(("ddraw", false));
        return finish(&pass);
    };

    // DirectDraw object + IDirectDraw2
    let mut dd1: *mut IUnknown = null_mut();
    let hr = unsafe { create(null_mut(), &mut dd1, null_mut()) };
    if !chk("DirectDrawCreate(NULL)", hr) {
        pass.push(("ddraw", false));
        return finish(&pass);
    }
    let mut dd: *mut IDirectDraw2 = null_mut();
    let hr = unsafe { query_interface(dd1, &IID_IDirectDraw2, &mut dd) };
    let ok = chk("QueryInterface(IDirectDraw2)", hr);
    pass.push(("ddraw", ok));
    if !ok {
        unsafe { release(&mut dd1) };
        return finish(&pass);
    }

    unsafe {
        let mut drv = [0u32; DDCAPS_WORDS];
        let mut hel = [0u32; DDCAPS_WORDS];
        // DDCAPS grew with each DirectX: DX5 = 364 bytes, DX3 = 316, DX6+ = 380.
        let mut got = false;
        for size in [364u32, 316, 380, 172] {
            drv = [0; DDCAPS_WORDS];
            hel = [0; DDCAPS_WORDS];
            drv[0] = size;
            hel[0] = size;
            let hr = com!(dd, GetCaps(drv.as_mut_ptr(), hel.as_mut_ptr()));
            if hr >= 0 {
                got = true;
                break;
            }
            log!("  IDirectDraw2::GetCaps(dwSize={}): {}", size, Hr(hr));
        }
        if got {
            dump_ddcaps("driver", &drv);
            dump_ddcaps("HEL", &hel);
        }
        for (name, caps) in [("VIDEOMEMORY", DDSCAPS_VIDEOMEMORY), ("TEXTURE", DDSCAPS_TEXTURE)] {
            let (mut total, mut free) = (0u32, 0u32);
            let mut c = DDSCAPS { caps };
            let hr = com!(dd, GetAvailableVidMem(&mut c, &mut total, &mut free));
            if hr >= 0 {
                log!("  GetAvailableVidMem({}): total {} KB, free {} KB", name, total / 1024, free / 1024);
            } else {
                log!("  GetAvailableVidMem({}): {}", name, Hr(hr));
            }
        }
        let mut sd = DDSURFACEDESC::new();
        if com!(dd, GetDisplayMode(&mut sd)) >= 0 {
            log!("  desktop mode: {}x{} {}", sd.width, sd.height, pf_string(&sd.pf));
        }
        let mut modes: Vec<(u32, u32, u32, u32)> = Vec::new();
        let hr = com!(dd, EnumDisplayModes(0, null_mut(), &mut modes as *mut _ as *mut c_void, mode_enum_cb));
        chk("EnumDisplayModes", hr);
        let mut s = String::new();
        for m in &modes {
            let tag = if m.2 == 16 { if m.3 == 0x3E0 { "(555)" } else if m.3 == 0x7E0 { "(565)" } else { "" } } else { "" };
            let _ = write!(s, " {}x{}x{}{}", m.0, m.1, m.2, tag);
        }
        log!("  display modes ({}):{}", modes.len(), s);
    }

    // Direct3D: DX5 IDirect3D2, or log the pre-DX5 device list via IDirect3D.
    let mut d3d: *mut IDirect3D2 = null_mut();
    let hr = unsafe { query_interface(dd1, &IID_IDirect3D2, &mut d3d) };
    let ok = chk("QueryInterface(IDirect3D2) [needs DirectX 5+]", hr);
    pass.push(("d3d2", ok));
    if !ok {
        let mut d3d1: *mut IDirect3D = null_mut();
        let hr = unsafe { query_interface(dd1, &IID_IDirect3D, &mut d3d1) };
        if chk("QueryInterface(IDirect3D) [DirectX 2/3]", hr) {
            let devs = unsafe { enum_devices_d3d1(d3d1) };
            dump_devices(&devs);
            unsafe { release(&mut d3d1) };
        }
        log!("This runtime has no IDirect3D2: install DirectX 5 or later.");
        unsafe {
            release(&mut dd);
            release(&mut dd1);
        }
        return finish(&pass);
    }
    let devs = unsafe { enum_devices_d3d2(d3d) };
    dump_devices(&devs);
    match choose_device(&devs, opts.force) {
        Some(i) => log!("Device choice: #{} {} \"{}\"", i, devs[i].kind.name(), devs[i].name),
        None => log!("Device choice: none can render at 16/32 bpp"),
    }
    unsafe { release(&mut dd1) }; // dd and d3d hold their own references
    crate::rt::flush_log();

    // fullscreen window
    let hinst = unsafe { GetModuleHandleA(null()) };
    let class = b"Ascent95D3D\0";
    let wc = WNDCLASSA {
        style: 0,
        lpfnWndProc: wndproc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    let hwnd = unsafe {
        RegisterClassA(&wc);
        CreateWindowExA(WS_EX_TOPMOST, class.as_ptr(), b"Ascent95 D3D probe\0".as_ptr(), WS_POPUP | WS_VISIBLE, 0, 0, 640, 480,
            null_mut(), null_mut(), hinst, null_mut())
    };
    if hwnd.is_null() {
        log!("CreateWindowExA: failed ({})", unsafe { GetLastError() });
        unsafe {
            release(&mut d3d);
            release(&mut dd);
        }
        pass.push(("window", false));
        return finish(&pass);
    }
    unsafe {
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        ShowCursor(0);
        EMERGENCY_DD = dd;
        EMERGENCY_HWND = hwnd;
        crate::rt::PANIC_CLEANUP = Some(emergency_restore);
    }

    // /modeonly: SetDisplayMode(/res) and nothing else for a few seconds, then back. For
    // tracing the display driver's mode set on the emulated NV1 (the 320x240 mode the DOS
    // build needs: the driver lists it for DirectDraw only, and its D3D device refuses it).
    if opts.mode_only {
        let (w, h) = opts.res.unwrap_or((320, 240));
        let ok = unsafe {
            let ok = chk("SetCooperativeLevel(EXCLUSIVE | FULLSCREEN)", com!(dd, SetCooperativeLevel(hwnd, DDSCL_EXCLUSIVE | DDSCL_FULLSCREEN | DDSCL_ALLOWREBOOT)))
                && chk(&alloc::format!("SetDisplayMode({}x{}x16)", w, h), com!(dd, SetDisplayMode(w, h, 16, 0, 0)));
            if ok {
                let mut sd = DDSURFACEDESC::new();
                if com!(dd, GetDisplayMode(&mut sd)) >= 0 {
                    log!("  mode now: {}x{} {}", sd.width, sd.height, pf_string(&sd.pf));
                }
                crate::rt::flush_log();
                Sleep(opts.secs * 1000);
            }
            chk("RestoreDisplayMode", com!(dd, RestoreDisplayMode()));
            chk("SetCooperativeLevel(NORMAL)", com!(dd, SetCooperativeLevel(hwnd, DDSCL_NORMAL)));
            EMERGENCY_DD = null_mut();
            release(&mut d3d);
            release(&mut dd);
            DestroyWindow(hwnd);
            ok
        };
        pass.push(("mode only", ok));
        return finish(&pass);
    }

    let mut modes = vec![(640, 480), (640, 400), (320, 240), (320, 200)];
    if let Some(r) = opts.res {
        modes.retain(|&m| m != r);
        modes.insert(0, r);
    }
    log!("Init (fullscreen, 16 bpp preferred):");
    let bopts = Options { hwnd, modes, force: opts.force, want_z: opts.want_z, bilinear: opts.bilinear, bpps: opts.bpps.clone(), soft: false };
    let mut backend = match D3dBackend::create(dd, d3d, &devs, &bopts) {
        Ok(b) => b,
        Err(e) => {
            log!("Backend init failed: {}", e);
            // D3dBackend::create's partial object was dropped, restoring the mode and
            // releasing dd/d3d.
            unsafe {
                EMERGENCY_DD = null_mut();
                DestroyWindow(hwnd);
            }
            pass.push(("device+mode", false));
            return finish(&pass);
        }
    };
    pass.push(("device+mode", true));
    if let Some(d) = &backend.device {
        log!("Running on: {} \"{}\" at {}x{}x{} ({}), Z buffer: {}", d.kind.name(), d.name, backend.width, backend.height, backend.bpp,
            pf_string(&backend.screen_pf), if backend.zbuf.is_null() { "none" } else { "16-bit" });
    }
    let mut s = String::new();
    for f in &backend.tex_formats {
        let _ = write!(s, "\r\n    {}", pf_string(&f.pf));
    }
    log!("  texture formats ({}):{}", backend.tex_formats.len(), s);
    crate::rt::flush_log();

    log!("Textures:");
    let mut mk = |name: &str, data: Vec<u32>| match backend.create_texture(64, 64, &data) {
        Ok(t) => Some(t),
        Err(e) => {
            log!("  {}: {}", name, e);
            None
        }
    };
    let tx = SceneTex { checker: mk("checker", tex_checker()), brick: mk("brick", tex_brick()), grad: mk("gradient", tex_gradient()) };
    let tex_ok = tx.checker.is_some() && tx.brick.is_some() && tx.grad.is_some();
    pass.push(("textures", tex_ok));
    backend.set_background(0.05, 0.05, 0.15);
    crate::rt::flush_log();

    // render loop
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let freq = freq.max(1);
    let t0 = qpc();
    let mut shot: Option<(u32, u32, Vec<u8>)> = None;
    let mut msg: MSG = unsafe { core::mem::zeroed() };
    let (mut ft_min, mut ft_max, mut prev) = (f64::MAX, 0.0f64, t0);
    if opts.hang {
        log!("/hangtest: hanging in fullscreen now; the watchdog must end the process");
        crate::rt::flush_log();
        loop {
            unsafe { Sleep(1000) };
        }
    }
    log!("Rendering {} s...", opts.secs);
    loop {
        unsafe {
            while PeekMessageA(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
        let now = qpc();
        let t = (now - t0) as f64 / freq as f64;
        let last = t >= opts.secs as f64 || unsafe { QUIT } || backend.stats.frames >= 5000;
        if backend.begin_frame() {
            draw_scene(&mut backend, &tx, t);
            if last {
                backend.end_scene();
                match backend.read_back_buffer() {
                    Ok(s) => shot = Some(s),
                    Err(e) => log!("  screenshot: {}", e),
                }
            }
            backend.present();
        } else if backend.stats.frames == 0 && t > 2.0 {
            log!("  BeginScene keeps failing; giving up");
            break;
        }
        let n2 = qpc();
        if backend.stats.frames > 1 {
            let ft = (n2 - prev) as f64 * 1000.0 / freq as f64;
            ft_min = ft_min.min(ft);
            ft_max = ft_max.max(ft);
        }
        prev = n2;
        if last {
            break;
        }
    }
    let secs = (qpc() - t0) as f64 / freq as f64;
    let st = backend.stats;
    let fps = if secs > 0.0 { st.frames as f64 / secs } else { 0.0 };
    log!("Rendered {} frames in {:.2} s: {:.1} fps (frame {:.1}..{:.1} ms){}", st.frames, secs, fps, ft_min, ft_max,
        if unsafe { QUIT } { " [Esc]" } else { "" });
    log!("  triangles in {} out {} (after clipping), DrawPrimitive calls {}, draw errors {}, flip errors {}, surfaces lost {}",
        st.tris_in, st.tris_out, st.draw_calls, st.draw_errors, st.flip_errors, st.surfaces_lost);
    pass.push(("render", st.frames > 0 && st.draw_errors == 0 && st.flip_errors == 0));

    log!("Shutdown:");
    backend.shutdown();
    unsafe {
        EMERGENCY_DD = null_mut();
        crate::rt::PANIC_CLEANUP = None;
        ShowCursor(1);
        DestroyWindow(hwnd);
    }
    drop(backend);

    let ok = match &shot {
        Some((w, h, rgb)) => {
            let p = path_in(&dir, "D3DSHOT.BMP");
            let ok = write_bmp(&p, *w, *h, rgb);
            log!("D3DSHOT.BMP {}x{} 24-bit: {}", w, h, if ok { "written" } else { "write FAILED" });
            ok
        }
        None => false,
    };
    pass.push(("screenshot", ok));
    finish(&pass)
}

fn finish(pass: &[(&str, bool)]) -> u32 {
    crate::rt::WATCHDOG_DONE.store(true, core::sync::atomic::Ordering::Release);
    crate::finish(pass)
}
