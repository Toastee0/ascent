//! Hand-written, no_std COM bindings for DirectDraw (IDirectDraw2, IDirectDrawSurface)
//! and Direct3D Immediate Mode as of **DirectX 5** (IDirect3D2, IDirect3DDevice2,
//! IDirect3DViewport2, IDirect3DTexture2, IDirect3DMaterial2).
//!
//! Vtable orders and struct layouts follow the DirectX 5 SDK headers (ddraw.h, d3d.h,
//! d3dtypes.h, d3dcaps.h); Wine's LGPL headers were used only as a cross-check for
//! the layout, and these definitions are our own. Methods we never call are kept
//! as `usize` placeholders so the slot numbering stays right. Sizes are checked at
//! compile time.
//!
//! ddraw.dll is loaded at run time (LoadLibraryA + GetProcAddress), not imported, so
//! ASCENT95.EXE still starts on a machine with no DirectX and can log that fact.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code, clippy::upper_case_acronyms)]

use crate::win32::*;
use core::ffi::c_void;

pub type HRESULT = i32;
pub const S_OK: HRESULT = 0;
pub const DD_OK: HRESULT = 0;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct GUID {
    pub d1: u32,
    pub d2: u16,
    pub d3: u16,
    pub d4: [u8; 8],
}

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID { d1, d2, d3, d4 }
}

impl core::fmt::Display for GUID {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let d = &self.d4;
        write!(f, "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            self.d1, self.d2, self.d3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7])
    }
}

// ------------------------------------------------------------------ IIDs / CLSIDs
pub const IID_IDirectDraw2: GUID = guid(0xB3A6F3E0, 0x2B43, 0x11CF, [0xA2, 0xDE, 0x00, 0xAA, 0x00, 0xB9, 0x33, 0x56]);
pub const IID_IDirect3D: GUID = guid(0x3BBA0080, 0x2421, 0x11CF, [0xA3, 0x1A, 0x00, 0xAA, 0x00, 0xB9, 0x33, 0x56]);
pub const IID_IDirect3D2: GUID = guid(0x6AAE1EC1, 0x662A, 0x11D0, [0x88, 0x9D, 0x00, 0xAA, 0x00, 0xBB, 0xB7, 0x6A]);
pub const IID_IDirect3DTexture2: GUID = guid(0x93281502, 0x8CF8, 0x11D0, [0x89, 0xAB, 0x00, 0xA0, 0xC9, 0x05, 0x41, 0x29]);
pub const IID_IDirect3DHALDevice: GUID = guid(0x84E63DE0, 0x46AA, 0x11CF, [0x81, 0x6F, 0x00, 0x00, 0xC0, 0x20, 0x15, 0x6E]);
pub const IID_IDirect3DRGBDevice: GUID = guid(0xA4665C60, 0x2673, 0x11CF, [0xA3, 0x1A, 0x00, 0xAA, 0x00, 0xB9, 0x33, 0x56]);
pub const IID_IDirect3DRampDevice: GUID = guid(0xF2086B20, 0x259F, 0x11CF, [0xA3, 0x1A, 0x00, 0xAA, 0x00, 0xB9, 0x33, 0x56]);
pub const IID_IDirect3DMMXDevice: GUID = guid(0x881949A1, 0xD6F3, 0x11D0, [0x89, 0xAB, 0x00, 0xA0, 0xC9, 0x05, 0x41, 0x29]);

// ------------------------------------------------------------------ DirectDraw constants
pub const DDSCL_FULLSCREEN: u32 = 0x1;
pub const DDSCL_ALLOWREBOOT: u32 = 0x2;
pub const DDSCL_NORMAL: u32 = 0x8;
pub const DDSCL_EXCLUSIVE: u32 = 0x10;

pub const DDSD_CAPS: u32 = 0x1;
pub const DDSD_HEIGHT: u32 = 0x2;
pub const DDSD_WIDTH: u32 = 0x4;
pub const DDSD_PITCH: u32 = 0x8;
pub const DDSD_BACKBUFFERCOUNT: u32 = 0x20;
pub const DDSD_ZBUFFERBITDEPTH: u32 = 0x40;
pub const DDSD_PIXELFORMAT: u32 = 0x1000;

pub const DDSCAPS_BACKBUFFER: u32 = 0x4;
pub const DDSCAPS_COMPLEX: u32 = 0x8;
pub const DDSCAPS_FLIP: u32 = 0x10;
pub const DDSCAPS_FRONTBUFFER: u32 = 0x20;
pub const DDSCAPS_OFFSCREENPLAIN: u32 = 0x40;
pub const DDSCAPS_PRIMARYSURFACE: u32 = 0x200;
pub const DDSCAPS_SYSTEMMEMORY: u32 = 0x800;
pub const DDSCAPS_TEXTURE: u32 = 0x1000;
pub const DDSCAPS_3DDEVICE: u32 = 0x2000;
pub const DDSCAPS_VIDEOMEMORY: u32 = 0x4000;
pub const DDSCAPS_ZBUFFER: u32 = 0x20000;
pub const DDSCAPS_MIPMAP: u32 = 0x400000;
pub const DDSCAPS_ALLOCONLOAD: u32 = 0x4000000;

pub const DDPF_ALPHAPIXELS: u32 = 0x1;
pub const DDPF_FOURCC: u32 = 0x4;
pub const DDPF_PALETTEINDEXED4: u32 = 0x8;
pub const DDPF_PALETTEINDEXED8: u32 = 0x20;
pub const DDPF_RGB: u32 = 0x40;
pub const DDPF_ZBUFFER: u32 = 0x400;

pub const DDLOCK_WAIT: u32 = 0x1;
pub const DDFLIP_WAIT: u32 = 0x1;
pub const DDBLT_COLORFILL: u32 = 0x400;
pub const DDBLT_WAIT: u32 = 0x0100_0000;
pub const DDCKEY_SRCBLT: u32 = 0x8;
pub const E_FAIL: HRESULT = 0x8000_4005u32 as HRESULT;

// DDBD_* bit-depth flags (D3DDEVICEDESC.dwDeviceRenderBitDepth etc.)
pub const DDBD_8: u32 = 0x800;
pub const DDBD_16: u32 = 0x400;
pub const DDBD_24: u32 = 0x200;
pub const DDBD_32: u32 = 0x100;

pub const DDENUMRET_OK: HRESULT = 1;
pub const D3DENUMRET_OK: HRESULT = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DDCOLORKEY {
    pub low: u32,
    pub high: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DDSCAPS {
    pub caps: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DDPIXELFORMAT {
    pub size: u32,
    pub flags: u32,
    pub four_cc: u32,
    /// dwRGBBitCount / dwYUVBitCount / dwZBufferBitDepth / dwAlphaBitDepth
    pub bit_count: u32,
    pub r_mask: u32,
    pub g_mask: u32,
    pub b_mask: u32,
    pub a_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DDSURFACEDESC {
    pub size: u32,
    pub flags: u32,
    pub height: u32,
    pub width: u32,
    /// lPitch / dwLinearSize
    pub pitch: i32,
    pub back_buffer_count: u32,
    /// dwMipMapCount / dwZBufferBitDepth / dwRefreshRate
    pub u1: u32,
    pub alpha_bit_depth: u32,
    pub reserved: u32,
    pub surface: *mut c_void,
    pub ck_dest_overlay: DDCOLORKEY,
    pub ck_dest_blt: DDCOLORKEY,
    pub ck_src_overlay: DDCOLORKEY,
    pub ck_src_blt: DDCOLORKEY,
    pub pf: DDPIXELFORMAT,
    pub caps: DDSCAPS,
}
const _: () = assert!(core::mem::size_of::<DDSURFACEDESC>() == 108);
const _: () = assert!(core::mem::size_of::<DDPIXELFORMAT>() == 32);

impl DDSURFACEDESC {
    pub fn new() -> Self {
        let mut d: Self = unsafe { core::mem::zeroed() };
        d.size = core::mem::size_of::<Self>() as u32;
        d
    }
}

/// DDBLTFX (100 bytes); we only use dwSize and dwFillColor.
#[repr(C)]
pub struct DDBLTFX {
    pub size: u32,
    pub pad: [u32; 19],
    pub fill_color: u32,
    pub ck: [u32; 4],
}
const _: () = assert!(core::mem::size_of::<DDBLTFX>() == 100);

/// DDCAPS is size-versioned (DX1/DX3/DX5/DX6 sizes differ); we pass a big zeroed buffer
/// and only read fields of the DX1 prefix by index.
pub const DDCAPS_WORDS: usize = 128;
pub mod ddcaps_idx {
    pub const CAPS: usize = 1;
    pub const CAPS2: usize = 2;
    pub const CKEY_CAPS: usize = 3;
    pub const FX_CAPS: usize = 4;
    pub const PAL_CAPS: usize = 6;
    pub const ZBUFFER_BIT_DEPTHS: usize = 14;
    pub const VIDMEM_TOTAL: usize = 15;
    pub const VIDMEM_FREE: usize = 16;
}

// ------------------------------------------------------------------ COM plumbing
pub type FnQI<T> = unsafe extern "system" fn(*mut T, *const GUID, *mut *mut c_void) -> HRESULT;
pub type FnRef<T> = unsafe extern "system" fn(*mut T) -> u32;

#[repr(C)]
pub struct IUnknownVtbl {
    pub QueryInterface: FnQI<IUnknown>,
    pub AddRef: FnRef<IUnknown>,
    pub Release: FnRef<IUnknown>,
}
#[repr(C)]
pub struct IUnknown {
    pub vtbl: *const IUnknownVtbl,
}

/// Release any COM pointer (all start with the IUnknown vtable) and null it.
pub unsafe fn release<T>(p: &mut *mut T) {
    if !p.is_null() {
        let u = *p as *mut IUnknown;
        ((*(*u).vtbl).Release)(u);
        *p = core::ptr::null_mut();
    }
}

pub unsafe fn query_interface<T, U>(p: *mut T, iid: &GUID, out: &mut *mut U) -> HRESULT {
    let u = p as *mut IUnknown;
    let mut o: *mut c_void = core::ptr::null_mut();
    let hr = ((*(*u).vtbl).QueryInterface)(u, iid, &mut o);
    *out = if hr >= 0 { o as *mut U } else { core::ptr::null_mut() };
    hr
}

// ------------------------------------------------------------------ IDirectDraw2
pub type LPDDENUMMODESCALLBACK = unsafe extern "system" fn(*mut DDSURFACEDESC, *mut c_void) -> HRESULT;
pub type LPDDENUMCALLBACKA = unsafe extern "system" fn(*mut GUID, *mut u8, *mut u8, *mut c_void) -> BOOL;

#[repr(C)]
pub struct IDirectDraw2Vtbl {
    pub QueryInterface: FnQI<IDirectDraw2>,
    pub AddRef: FnRef<IDirectDraw2>,
    pub Release: FnRef<IDirectDraw2>,
    pub Compact: usize,
    pub CreateClipper: usize,
    pub CreatePalette: usize,
    pub CreateSurface: unsafe extern "system" fn(*mut IDirectDraw2, *mut DDSURFACEDESC, *mut *mut IDirectDrawSurface, *mut c_void) -> HRESULT,
    pub DuplicateSurface: usize,
    pub EnumDisplayModes: unsafe extern "system" fn(*mut IDirectDraw2, u32, *mut DDSURFACEDESC, *mut c_void, LPDDENUMMODESCALLBACK) -> HRESULT,
    pub EnumSurfaces: usize,
    pub FlipToGDISurface: unsafe extern "system" fn(*mut IDirectDraw2) -> HRESULT,
    pub GetCaps: unsafe extern "system" fn(*mut IDirectDraw2, *mut u32, *mut u32) -> HRESULT,
    pub GetDisplayMode: unsafe extern "system" fn(*mut IDirectDraw2, *mut DDSURFACEDESC) -> HRESULT,
    pub GetFourCCCodes: usize,
    pub GetGDISurface: usize,
    pub GetMonitorFrequency: usize,
    pub GetScanLine: usize,
    pub GetVerticalBlankStatus: usize,
    pub Initialize: usize,
    pub RestoreDisplayMode: unsafe extern "system" fn(*mut IDirectDraw2) -> HRESULT,
    pub SetCooperativeLevel: unsafe extern "system" fn(*mut IDirectDraw2, HWND, u32) -> HRESULT,
    /// IDirectDraw2 form: width, height, bpp, refresh rate, flags
    pub SetDisplayMode: unsafe extern "system" fn(*mut IDirectDraw2, u32, u32, u32, u32, u32) -> HRESULT,
    pub WaitForVerticalBlank: usize,
    pub GetAvailableVidMem: unsafe extern "system" fn(*mut IDirectDraw2, *mut DDSCAPS, *mut u32, *mut u32) -> HRESULT,
}
#[repr(C)]
pub struct IDirectDraw2 {
    pub vtbl: *const IDirectDraw2Vtbl,
}

// ------------------------------------------------------------------ IDirectDrawSurface (v1)
#[repr(C)]
pub struct IDirectDrawSurfaceVtbl {
    pub QueryInterface: FnQI<IDirectDrawSurface>,
    pub AddRef: FnRef<IDirectDrawSurface>,
    pub Release: FnRef<IDirectDrawSurface>,
    pub AddAttachedSurface: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut IDirectDrawSurface) -> HRESULT,
    pub AddOverlayDirtyRect: usize,
    pub Blt: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut RECT, *mut IDirectDrawSurface, *mut RECT, u32, *mut DDBLTFX) -> HRESULT,
    pub BltBatch: usize,
    pub BltFast: usize,
    pub DeleteAttachedSurface: unsafe extern "system" fn(*mut IDirectDrawSurface, u32, *mut IDirectDrawSurface) -> HRESULT,
    pub EnumAttachedSurfaces: usize,
    pub EnumOverlayZOrders: usize,
    pub Flip: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut IDirectDrawSurface, u32) -> HRESULT,
    pub GetAttachedSurface: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut DDSCAPS, *mut *mut IDirectDrawSurface) -> HRESULT,
    pub GetBltStatus: usize,
    pub GetCaps: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut DDSCAPS) -> HRESULT,
    pub GetClipper: usize,
    pub GetColorKey: usize,
    pub GetDC: usize,
    pub GetFlipStatus: usize,
    pub GetOverlayPosition: usize,
    pub GetPalette: usize,
    pub GetPixelFormat: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut DDPIXELFORMAT) -> HRESULT,
    pub GetSurfaceDesc: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut DDSURFACEDESC) -> HRESULT,
    pub Initialize: usize,
    pub IsLost: unsafe extern "system" fn(*mut IDirectDrawSurface) -> HRESULT,
    pub Lock: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut RECT, *mut DDSURFACEDESC, u32, HANDLE) -> HRESULT,
    pub ReleaseDC: usize,
    pub Restore: unsafe extern "system" fn(*mut IDirectDrawSurface) -> HRESULT,
    pub SetClipper: usize,
    pub SetColorKey: unsafe extern "system" fn(*mut IDirectDrawSurface, u32, *mut DDCOLORKEY) -> HRESULT,
    pub SetOverlayPosition: usize,
    pub SetPalette: usize,
    pub Unlock: unsafe extern "system" fn(*mut IDirectDrawSurface, *mut c_void) -> HRESULT,
    pub UpdateOverlay: usize,
    pub UpdateOverlayDisplay: usize,
    pub UpdateOverlayZOrder: usize,
}
#[repr(C)]
pub struct IDirectDrawSurface {
    pub vtbl: *const IDirectDrawSurfaceVtbl,
}

// ------------------------------------------------------------------ Direct3D types
pub type D3DVALUE = f32;
pub type D3DCOLOR = u32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DPRIMCAPS {
    pub size: u32,
    pub misc_caps: u32,
    pub raster_caps: u32,
    pub z_cmp_caps: u32,
    pub src_blend_caps: u32,
    pub dest_blend_caps: u32,
    pub alpha_cmp_caps: u32,
    pub shade_caps: u32,
    pub texture_caps: u32,
    pub texture_filter_caps: u32,
    pub texture_blend_caps: u32,
    pub texture_address_caps: u32,
    pub stipple_width: u32,
    pub stipple_height: u32,
}
const _: () = assert!(core::mem::size_of::<D3DPRIMCAPS>() == 56);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DTRANSFORMCAPS {
    pub size: u32,
    pub caps: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DLIGHTINGCAPS {
    pub size: u32,
    pub caps: u32,
    pub lighting_model: u32,
    pub num_lights: u32,
}

/// D3DDEVICEDESC as of DirectX 5 (204 bytes). DX2/DX3 runtimes pass a 172-byte
/// version (no texture size / stipple fields): check `size` before trusting the tail.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DDEVICEDESC {
    pub size: u32,
    pub flags: u32,
    pub color_model: u32,
    pub dev_caps: u32,
    pub transform_caps: D3DTRANSFORMCAPS,
    pub clipping: BOOL,
    pub lighting_caps: D3DLIGHTINGCAPS,
    pub line_caps: D3DPRIMCAPS,
    pub tri_caps: D3DPRIMCAPS,
    pub device_render_bit_depth: u32,
    pub device_z_buffer_bit_depth: u32,
    pub max_buffer_size: u32,
    pub max_vertex_count: u32,
    // ---- DirectX 5 ----
    pub min_texture_width: u32,
    pub min_texture_height: u32,
    pub max_texture_width: u32,
    pub max_texture_height: u32,
    pub min_stipple_width: u32,
    pub max_stipple_width: u32,
    pub min_stipple_height: u32,
    pub max_stipple_height: u32,
}
pub const D3DDEVICEDESC_DX3_SIZE: u32 = 172;
pub const D3DDEVICEDESC_DX5_SIZE: u32 = 204;
const _: () = assert!(core::mem::size_of::<D3DDEVICEDESC>() == 204);

impl D3DDEVICEDESC {
    /// Copies a driver-provided desc (whatever its dwSize) into a zero-filled DX5 desc.
    pub unsafe fn from_ptr(p: *const D3DDEVICEDESC) -> Self {
        let mut d = Self::default();
        if p.is_null() {
            return d;
        }
        let n = ((*p).size as usize).min(core::mem::size_of::<Self>());
        core::ptr::copy_nonoverlapping(p as *const u8, &mut d as *mut Self as *mut u8, n);
        d
    }
    pub fn new() -> Self {
        Self { size: D3DDEVICEDESC_DX5_SIZE, ..Default::default() }
    }
}

/// Pre-transformed, pre-lit vertex (D3DTLVERTEX, 32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DTLVERTEX {
    pub sx: f32,
    pub sy: f32,
    pub sz: f32,
    pub rhw: f32,
    pub color: D3DCOLOR,
    pub specular: D3DCOLOR,
    pub tu: f32,
    pub tv: f32,
}
const _: () = assert!(core::mem::size_of::<D3DTLVERTEX>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DVIEWPORT2 {
    pub size: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub clip_x: f32,
    pub clip_y: f32,
    pub clip_width: f32,
    pub clip_height: f32,
    pub min_z: f32,
    pub max_z: f32,
}
const _: () = assert!(core::mem::size_of::<D3DVIEWPORT2>() == 44);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DRECT {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DCOLORVALUE {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DMATERIAL {
    pub size: u32,
    pub diffuse: D3DCOLORVALUE,
    pub ambient: D3DCOLORVALUE,
    pub specular: D3DCOLORVALUE,
    pub emissive: D3DCOLORVALUE,
    pub power: f32,
    pub texture: u32,
    pub ramp_size: u32,
}
const _: () = assert!(core::mem::size_of::<D3DMATERIAL>() == 80);

// D3DDEVICEDESC.dwFlags (D3DDD_*)
pub const D3DDD_COLORMODEL: u32 = 0x1;
pub const D3DCOLOR_MONO: u32 = 1;
pub const D3DCOLOR_RGB: u32 = 2;

// primitive / vertex types, DrawPrimitive flags
pub const D3DPT_TRIANGLELIST: u32 = 4;
pub const D3DVT_TLVERTEX: u32 = 3;
pub const D3DDP_WAIT: u32 = 0x1;
pub const D3DDP_DONOTCLIP: u32 = 0x4;
/// DX5 limit on vertices per DrawPrimitive call (D3DMAXNUMVERTICES).
pub const D3DMAXNUMVERTICES: usize = 1024;

pub const D3DCLEAR_TARGET: u32 = 0x1;
pub const D3DCLEAR_ZBUFFER: u32 = 0x2;

// render states (D3DRENDERSTATETYPE) and values
pub const D3DRENDERSTATE_TEXTUREHANDLE: u32 = 1;
pub const D3DRENDERSTATE_TEXTUREADDRESS: u32 = 3;
pub const D3DRENDERSTATE_TEXTUREPERSPECTIVE: u32 = 4;
pub const D3DRENDERSTATE_ZENABLE: u32 = 7;
pub const D3DRENDERSTATE_FILLMODE: u32 = 8;
pub const D3DRENDERSTATE_SHADEMODE: u32 = 9;
pub const D3DRENDERSTATE_ZWRITEENABLE: u32 = 14;
pub const D3DRENDERSTATE_TEXTUREMAG: u32 = 17;
pub const D3DRENDERSTATE_TEXTUREMIN: u32 = 18;
pub const D3DRENDERSTATE_SRCBLEND: u32 = 19;
pub const D3DRENDERSTATE_DESTBLEND: u32 = 20;
pub const D3DRENDERSTATE_TEXTUREMAPBLEND: u32 = 21;
pub const D3DRENDERSTATE_CULLMODE: u32 = 22;
pub const D3DRENDERSTATE_ZFUNC: u32 = 23;
pub const D3DRENDERSTATE_DITHERENABLE: u32 = 26;
pub const D3DRENDERSTATE_ALPHABLENDENABLE: u32 = 27;
pub const D3DRENDERSTATE_SPECULARENABLE: u32 = 29;
pub const D3DRENDERSTATE_COLORKEYENABLE: u32 = 41;

pub const D3DBLEND_SRCALPHA: u32 = 5;
pub const D3DBLEND_INVSRCALPHA: u32 = 6;
pub const D3DPBLENDCAPS_SRCALPHA: u32 = 0x10;
pub const D3DPBLENDCAPS_INVSRCALPHA: u32 = 0x20;
pub const D3DTBLEND_MODULATEALPHA: u32 = 4;
pub const D3DPTBLENDCAPS_MODULATEALPHA: u32 = 0x8;
pub const D3DPTEXTURECAPS_ALPHA: u32 = 0x4;
pub const D3DPTEXTURECAPS_TRANSPARENCY: u32 = 0x8;

pub const D3DFILL_SOLID: u32 = 3;
pub const D3DSHADE_FLAT: u32 = 1;
pub const D3DSHADE_GOURAUD: u32 = 2;
pub const D3DCULL_NONE: u32 = 1;
pub const D3DCMP_LESSEQUAL: u32 = 4;
pub const D3DFILTER_NEAREST: u32 = 1;
pub const D3DFILTER_LINEAR: u32 = 2;
pub const D3DTBLEND_DECAL: u32 = 1;
pub const D3DTBLEND_MODULATE: u32 = 2;
pub const D3DTBLEND_COPY: u32 = 7;
pub const D3DTADDRESS_WRAP: u32 = 1;

// caps bits
pub const D3DDEVCAPS_DRAWPRIMTLVERTEX: u32 = 0x400;
pub const D3DDEVCAPS_TEXTURESYSTEMMEMORY: u32 = 0x100;
pub const D3DDEVCAPS_TEXTUREVIDEOMEMORY: u32 = 0x200;
pub const D3DPTEXTURECAPS_PERSPECTIVE: u32 = 0x1;
pub const D3DPTEXTURECAPS_POW2: u32 = 0x2;
pub const D3DPTEXTURECAPS_SQUAREONLY: u32 = 0x20;
pub const D3DPTBLENDCAPS_DECAL: u32 = 0x1;
pub const D3DPTBLENDCAPS_MODULATE: u32 = 0x2;
pub const D3DPTBLENDCAPS_COPY: u32 = 0x40;
pub const D3DPSHADECAPS_COLORGOURAUDRGB: u32 = 0x8;

// ------------------------------------------------------------------ IDirect3D (v1, DX2/DX3), enumeration only
pub type LPD3DENUMDEVICESCALLBACK =
    unsafe extern "system" fn(*mut GUID, *mut u8, *mut u8, *mut D3DDEVICEDESC, *mut D3DDEVICEDESC, *mut c_void) -> HRESULT;
pub type LPD3DENUMTEXTUREFORMATSCALLBACK = unsafe extern "system" fn(*mut DDSURFACEDESC, *mut c_void) -> HRESULT;

#[repr(C)]
pub struct IDirect3DVtbl {
    pub QueryInterface: FnQI<IDirect3D>,
    pub AddRef: FnRef<IDirect3D>,
    pub Release: FnRef<IDirect3D>,
    pub Initialize: usize,
    pub EnumDevices: unsafe extern "system" fn(*mut IDirect3D, LPD3DENUMDEVICESCALLBACK, *mut c_void) -> HRESULT,
    pub CreateLight: usize,
    pub CreateMaterial: usize,
    pub CreateViewport: usize,
    pub FindDevice: usize,
}
#[repr(C)]
pub struct IDirect3D {
    pub vtbl: *const IDirect3DVtbl,
}

// ------------------------------------------------------------------ IDirect3D2 (DX5)
#[repr(C)]
pub struct IDirect3D2Vtbl {
    pub QueryInterface: FnQI<IDirect3D2>,
    pub AddRef: FnRef<IDirect3D2>,
    pub Release: FnRef<IDirect3D2>,
    pub EnumDevices: unsafe extern "system" fn(*mut IDirect3D2, LPD3DENUMDEVICESCALLBACK, *mut c_void) -> HRESULT,
    pub CreateLight: usize,
    pub CreateMaterial: unsafe extern "system" fn(*mut IDirect3D2, *mut *mut IDirect3DMaterial2, *mut c_void) -> HRESULT,
    pub CreateViewport: unsafe extern "system" fn(*mut IDirect3D2, *mut *mut IDirect3DViewport2, *mut c_void) -> HRESULT,
    pub FindDevice: usize,
    pub CreateDevice: unsafe extern "system" fn(*mut IDirect3D2, *const GUID, *mut IDirectDrawSurface, *mut *mut IDirect3DDevice2) -> HRESULT,
}
#[repr(C)]
pub struct IDirect3D2 {
    pub vtbl: *const IDirect3D2Vtbl,
}

// ------------------------------------------------------------------ IDirect3DDevice2 (DX5)
#[repr(C)]
pub struct IDirect3DDevice2Vtbl {
    pub QueryInterface: FnQI<IDirect3DDevice2>,
    pub AddRef: FnRef<IDirect3DDevice2>,
    pub Release: FnRef<IDirect3DDevice2>,
    pub GetCaps: unsafe extern "system" fn(*mut IDirect3DDevice2, *mut D3DDEVICEDESC, *mut D3DDEVICEDESC) -> HRESULT,
    pub SwapTextureHandles: usize,
    pub GetStats: usize,
    pub AddViewport: unsafe extern "system" fn(*mut IDirect3DDevice2, *mut IDirect3DViewport2) -> HRESULT,
    pub DeleteViewport: unsafe extern "system" fn(*mut IDirect3DDevice2, *mut IDirect3DViewport2) -> HRESULT,
    pub NextViewport: usize,
    pub EnumTextureFormats: unsafe extern "system" fn(*mut IDirect3DDevice2, LPD3DENUMTEXTUREFORMATSCALLBACK, *mut c_void) -> HRESULT,
    pub BeginScene: unsafe extern "system" fn(*mut IDirect3DDevice2) -> HRESULT,
    pub EndScene: unsafe extern "system" fn(*mut IDirect3DDevice2) -> HRESULT,
    pub GetDirect3D: usize,
    pub SetCurrentViewport: unsafe extern "system" fn(*mut IDirect3DDevice2, *mut IDirect3DViewport2) -> HRESULT,
    pub GetCurrentViewport: usize,
    pub SetRenderTarget: usize,
    pub GetRenderTarget: usize,
    pub Begin: usize,
    pub BeginIndexed: usize,
    pub Vertex: usize,
    pub Index: usize,
    pub End: usize,
    pub GetRenderState: unsafe extern "system" fn(*mut IDirect3DDevice2, u32, *mut u32) -> HRESULT,
    pub SetRenderState: unsafe extern "system" fn(*mut IDirect3DDevice2, u32, u32) -> HRESULT,
    pub GetLightState: usize,
    pub SetLightState: usize,
    pub SetTransform: usize,
    pub GetTransform: usize,
    pub MultiplyTransform: usize,
    pub DrawPrimitive: unsafe extern "system" fn(*mut IDirect3DDevice2, u32, u32, *mut c_void, u32, u32) -> HRESULT,
    pub DrawIndexedPrimitive: usize,
    pub SetClipStatus: usize,
    pub GetClipStatus: usize,
}
#[repr(C)]
pub struct IDirect3DDevice2 {
    pub vtbl: *const IDirect3DDevice2Vtbl,
}

// ------------------------------------------------------------------ IDirect3DViewport2 (DX5)
#[repr(C)]
pub struct IDirect3DViewport2Vtbl {
    pub QueryInterface: FnQI<IDirect3DViewport2>,
    pub AddRef: FnRef<IDirect3DViewport2>,
    pub Release: FnRef<IDirect3DViewport2>,
    pub Initialize: usize,
    pub GetViewport: usize,
    pub SetViewport: usize,
    pub TransformVertices: usize,
    pub LightElements: usize,
    pub SetBackground: unsafe extern "system" fn(*mut IDirect3DViewport2, u32) -> HRESULT,
    pub GetBackground: usize,
    pub SetBackgroundDepth: usize,
    pub GetBackgroundDepth: usize,
    pub Clear: unsafe extern "system" fn(*mut IDirect3DViewport2, u32, *mut D3DRECT, u32) -> HRESULT,
    pub AddLight: usize,
    pub DeleteLight: usize,
    pub NextLight: usize,
    pub GetViewport2: usize,
    pub SetViewport2: unsafe extern "system" fn(*mut IDirect3DViewport2, *mut D3DVIEWPORT2) -> HRESULT,
}
#[repr(C)]
pub struct IDirect3DViewport2 {
    pub vtbl: *const IDirect3DViewport2Vtbl,
}

// ------------------------------------------------------------------ IDirect3DTexture2 (DX5)
#[repr(C)]
pub struct IDirect3DTexture2Vtbl {
    pub QueryInterface: FnQI<IDirect3DTexture2>,
    pub AddRef: FnRef<IDirect3DTexture2>,
    pub Release: FnRef<IDirect3DTexture2>,
    pub GetHandle: unsafe extern "system" fn(*mut IDirect3DTexture2, *mut IDirect3DDevice2, *mut u32) -> HRESULT,
    pub PaletteChanged: usize,
    pub Load: unsafe extern "system" fn(*mut IDirect3DTexture2, *mut IDirect3DTexture2) -> HRESULT,
}
#[repr(C)]
pub struct IDirect3DTexture2 {
    pub vtbl: *const IDirect3DTexture2Vtbl,
}

// ------------------------------------------------------------------ IDirect3DMaterial2 (DX5)
#[repr(C)]
pub struct IDirect3DMaterial2Vtbl {
    pub QueryInterface: FnQI<IDirect3DMaterial2>,
    pub AddRef: FnRef<IDirect3DMaterial2>,
    pub Release: FnRef<IDirect3DMaterial2>,
    pub SetMaterial: unsafe extern "system" fn(*mut IDirect3DMaterial2, *mut D3DMATERIAL) -> HRESULT,
    pub GetMaterial: usize,
    pub GetHandle: unsafe extern "system" fn(*mut IDirect3DMaterial2, *mut IDirect3DDevice2, *mut u32) -> HRESULT,
}
#[repr(C)]
pub struct IDirect3DMaterial2 {
    pub vtbl: *const IDirect3DMaterial2Vtbl,
}

/// Calls a COM method: `com!(ptr, Method(args...))` → `((*(*ptr).vtbl).Method)(ptr, args...)`.
#[macro_export]
macro_rules! com {
    ($p:expr, $m:ident($($a:expr),* $(,)?)) => {{
        let __p = $p;
        ((*(*__p).vtbl).$m)(__p $(, $a)*)
    }};
}

// ------------------------------------------------------------------ ddraw.dll entry points (run-time linked)
pub type FnDirectDrawCreate = unsafe extern "system" fn(*mut GUID, *mut *mut IUnknown, *mut c_void) -> HRESULT;
pub type FnDirectDrawEnumerateA = unsafe extern "system" fn(LPDDENUMCALLBACKA, *mut c_void) -> HRESULT;

// ------------------------------------------------------------------ HRESULT names
const fn dd(code: u32) -> u32 {
    0x8876_0000 | code
}

/// Symbolic name of a DirectDraw/Direct3D/COM HRESULT (or "?").
pub fn hr_name(hr: HRESULT) -> &'static str {
    let u = hr as u32;
    match u {
        0 => "OK",
        1 => "S_FALSE",
        0x8000_4001 => "E_NOTIMPL/DDERR_UNSUPPORTED",
        0x8000_4002 => "E_NOINTERFACE",
        0x8000_4005 => "E_FAIL/DDERR_GENERIC",
        0x8007_000E => "E_OUTOFMEMORY",
        0x8007_0057 => "E_INVALIDARG/DDERR_INVALIDPARAMS",
        0x8004_01F0 => "CO_E_NOTINITIALIZED",
        _ if u == dd(5) => "DDERR_ALREADYINITIALIZED",
        _ if u == dd(10) => "DDERR_CANNOTATTACHSURFACE",
        _ if u == dd(20) => "DDERR_CANNOTDETACHSURFACE",
        _ if u == dd(40) => "DDERR_CURRENTLYNOTAVAIL",
        _ if u == dd(55) => "DDERR_EXCEPTION",
        _ if u == dd(90) => "DDERR_HEIGHTALIGN",
        _ if u == dd(95) => "DDERR_INCOMPATIBLEPRIMARY",
        _ if u == dd(100) => "DDERR_INVALIDCAPS",
        _ if u == dd(120) => "DDERR_INVALIDMODE",
        _ if u == dd(130) => "DDERR_INVALIDOBJECT",
        _ if u == dd(145) => "DDERR_INVALIDPIXELFORMAT",
        _ if u == dd(150) => "DDERR_INVALIDRECT",
        _ if u == dd(160) => "DDERR_LOCKEDSURFACES",
        _ if u == dd(170) => "DDERR_NO3D",
        _ if u == dd(212) => "DDERR_NOCOOPERATIVELEVELSET",
        _ if u == dd(222) => "DDERR_NODIRECTDRAWSUPPORT",
        _ if u == dd(225) => "DDERR_NOEXCLUSIVEMODE",
        _ if u == dd(230) => "DDERR_NOFLIPHW",
        _ if u == dd(255) => "DDERR_NOTFOUND",
        _ if u == dd(330) => "DDERR_NOTEXTUREHW",
        _ if u == dd(340) => "DDERR_NOZBUFFERHW",
        _ if u == dd(360) => "DDERR_OUTOFCAPS",
        _ if u == dd(380) => "DDERR_OUTOFVIDEOMEMORY",
        _ if u == dd(410) => "DDERR_SURFACEALREADYATTACHED",
        _ if u == dd(430) => "DDERR_SURFACEBUSY",
        _ if u == dd(435) => "DDERR_CANTLOCKSURFACE",
        _ if u == dd(440) => "DDERR_SURFACEISOBSCURED",
        _ if u == dd(450) => "DDERR_SURFACELOST",
        _ if u == dd(460) => "DDERR_SURFACENOTATTACHED",
        _ if u == dd(470) => "DDERR_TOOBIGHEIGHT",
        _ if u == dd(480) => "DDERR_TOOBIGSIZE",
        _ if u == dd(490) => "DDERR_TOOBIGWIDTH",
        _ if u == dd(510) => "DDERR_UNSUPPORTEDFORMAT",
        _ if u == dd(520) => "DDERR_UNSUPPORTEDMASK",
        _ if u == dd(540) => "DDERR_WASSTILLDRAWING",
        _ if u == dd(560) => "DDERR_XALIGN",
        _ if u == dd(561) => "DDERR_INVALIDDIRECTDRAWGUID",
        _ if u == dd(562) => "DDERR_DIRECTDRAWALREADYCREATED",
        _ if u == dd(563) => "DDERR_NODIRECTDRAWHW",
        _ if u == dd(564) => "DDERR_PRIMARYSURFACEALREADYEXISTS",
        _ if u == dd(565) => "DDERR_NOEMULATION",
        _ if u == dd(569) => "DDERR_NOHWND",
        _ if u == dd(570) => "DDERR_HWNDSUBCLASSED",
        _ if u == dd(571) => "DDERR_HWNDALREADYSET",
        _ if u == dd(581) => "DDERR_EXCLUSIVEMODEALREADYSET",
        _ if u == dd(582) => "DDERR_NOTFLIPPABLE",
        _ if u == dd(584) => "DDERR_NOTLOCKED",
        _ if u == dd(587) => "DDERR_WRONGMODE",
        _ if u == dd(588) => "DDERR_IMPLICITLYCREATED",
        _ if u == dd(590) => "DDERR_UNSUPPORTEDMODE",
        _ if u == dd(592) => "DDERR_INVALIDSURFACETYPE",
        _ if u == dd(700) => "D3DERR_BADMAJORVERSION",
        _ if u == dd(701) => "D3DERR_BADMINORVERSION",
        _ if u == dd(705) => "D3DERR_INVALID_DEVICE",
        _ if u == dd(706) => "D3DERR_INITFAILED",
        _ if u == dd(720) => "D3DERR_TEXTURE_NO_SUPPORT",
        _ if u == dd(721) => "D3DERR_TEXTURE_CREATE_FAILED",
        _ if u == dd(725) => "D3DERR_TEXTURE_LOAD_FAILED",
        _ if u == dd(729) => "D3DERR_TEXTURE_GETSURF_FAILED",
        _ if u == dd(740) => "D3DERR_SETVIEWPORTDATA_FAILED",
        _ if u == dd(741) => "D3DERR_INVALIDCURRENTVIEWPORT",
        _ if u == dd(742) => "D3DERR_INVALIDPRIMITIVETYPE",
        _ if u == dd(743) => "D3DERR_INVALIDVERTEXTYPE",
        _ if u == dd(744) => "D3DERR_TEXTURE_BADSIZE",
        _ if u == dd(745) => "D3DERR_INVALIDRAMPTEXTURE",
        _ if u == dd(750) => "D3DERR_MATERIAL_CREATE_FAILED",
        _ if u == dd(754) => "D3DERR_ZBUFF_NEEDS_SYSTEMMEMORY",
        _ if u == dd(755) => "D3DERR_ZBUFF_NEEDS_VIDEOMEMORY",
        _ if u == dd(756) => "D3DERR_SURFACENOTINVIDMEM",
        _ if u == dd(770) => "D3DERR_SCENE_IN_SCENE",
        _ if u == dd(771) => "D3DERR_SCENE_NOT_IN_SCENE",
        _ if u == dd(772) => "D3DERR_SCENE_BEGIN_FAILED",
        _ if u == dd(773) => "D3DERR_SCENE_END_FAILED",
        _ if u == dd(780) => "D3DERR_INBEGIN",
        _ if u == dd(781) => "D3DERR_NOTINBEGIN",
        _ if u == dd(782) => "D3DERR_NOVIEWPORTS",
        _ if u == dd(783) => "D3DERR_VIEWPORTDATANOTSET",
        _ if u == dd(784) => "D3DERR_VIEWPORTHASNODEVICE",
        _ if u == dd(785) => "D3DERR_NOCURRENTVIEWPORT",
        _ => "?",
    }
}

pub const DDERR_SURFACELOST: HRESULT = dd(450) as HRESULT;
pub const DDERR_WASSTILLDRAWING: HRESULT = dd(540) as HRESULT;

/// Formats "0x8876017C DDERR_OUTOFVIDEOMEMORY".
pub struct Hr(pub HRESULT);
impl core::fmt::Display for Hr {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{:#010X} {}", self.0 as u32, hr_name(self.0))
    }
}
