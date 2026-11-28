//! BAR0 address map and register offsets.
//!
//! Sources: `docs/nv1/programming-model.md` §E (which cites the MIT `nv1_ref.h` register map and
//! static analysis of NVIDIA's resource manager). Only the registers the model gives meaning to are
//! named here; everything else in a block is plain read/write storage.

// ---- Block bases --------------------------------------------------------------------------------
pub const PMC: u32 = 0x000000;
pub const PBUS: u32 = 0x001000;
pub const PFIFO: u32 = 0x002000;
pub const PDMA: u32 = 0x100000;
pub const PTIMER: u32 = 0x101000;
pub const PAUDIO: u32 = 0x300000;
pub const PGRAPH: u32 = 0x400000;
pub const PFB: u32 = 0x600000;
pub const PRAM: u32 = 0x602000;
pub const PRAMAU: u32 = 0x604000;
pub const PAUTH: u32 = 0x605000;
pub const PRAMPW: u32 = 0x606000;
pub const PEXTDEV: u32 = 0x608000;
pub const PRAMHT: u32 = 0x640000;
pub const PRAMFC: u32 = 0x648000;
pub const PRAMRO: u32 = 0x650000;
pub const PRAMIN: u32 = 0x700000;
pub const USER: u32 = 0x800000;
pub const PDFB: u32 = 0x1000000;

/// Total BAR0 decode (32 MB; VRAM sits in the top half).
pub const BAR0_SIZE: u32 = 0x2000000;

// ---- PMC ----------------------------------------------------------------------------------------
pub const PMC_BOOT_0: u32 = 0x000000;
pub const PMC_DEBUG_0: u32 = 0x000080;
pub const PMC_INTR_0: u32 = 0x000100;
pub const PMC_INTR_EN_0: u32 = 0x000140;
pub const PMC_INTR_READ_0: u32 = 0x000160;
pub const PMC_ENABLE: u32 = 0x000200;

/// PMC_INTR_0 / PMC_ENABLE unit bit positions.
pub const UNIT_PAUDIO: u32 = 1 << 0;
pub const UNIT_PDMA: u32 = 1 << 4;
pub const UNIT_PFIFO: u32 = 1 << 8;
pub const UNIT_PGRAPH: u32 = 1 << 12;
pub const UNIT_PRM: u32 = 1 << 16;
pub const UNIT_PTIMER: u32 = 1 << 20;
pub const UNIT_PFB: u32 = 1 << 24;
pub const PMC_INTR_SOFTWARE: u32 = 1 << 28;

// ---- PFIFO --------------------------------------------------------------------------------------
pub const PFIFO_DELAY_0: u32 = 0x002040;
pub const PFIFO_DEBUG_0: u32 = 0x002080;
pub const PFIFO_INTR_0: u32 = 0x002100;
pub const PFIFO_INTR_EN_0: u32 = 0x002140;
pub const PFIFO_CONFIG_0: u32 = 0x002200;
pub const PFIFO_RUNOUT_STATUS: u32 = 0x002400;
pub const PFIFO_RUNOUT_PUT: u32 = 0x002410;
pub const PFIFO_RUNOUT_GET: u32 = 0x002420;
pub const PFIFO_CACHES: u32 = 0x002500;
pub const PFIFO_DEVICE_0: u32 = 0x002800; // 128 entries, unused by NVIDIA's RM
pub const PFIFO_CACHE0_PUSH0: u32 = 0x003000;
pub const PFIFO_CACHE0_PUSH1: u32 = 0x003010;
pub const PFIFO_CACHE0_PULL0: u32 = 0x003040;
pub const PFIFO_CACHE0_PULL1: u32 = 0x003050;
pub const PFIFO_CACHE0_STATUS: u32 = 0x003020;
pub const PFIFO_CACHE0_PUT: u32 = 0x003030;
pub const PFIFO_CACHE0_GET: u32 = 0x003070;
pub const PFIFO_CACHE0_CTX: u32 = 0x003080;
pub const PFIFO_CACHE0_METHOD: u32 = 0x003100;
pub const PFIFO_CACHE0_DATA: u32 = 0x003104;
pub const PFIFO_CACHE1_PUSH0: u32 = 0x003200;
pub const PFIFO_CACHE1_PUSH1: u32 = 0x003210;
pub const PFIFO_CACHE1_STATUS: u32 = 0x003220;
pub const PFIFO_CACHE1_PUT: u32 = 0x003230;
pub const PFIFO_CACHE1_PULL0: u32 = 0x003240;
pub const PFIFO_CACHE1_PULL1: u32 = 0x003250;
pub const PFIFO_CACHE1_GET: u32 = 0x003270;
pub const PFIFO_CACHE1_CTX_0: u32 = 0x003280; // 8 entries, stride 16
pub const PFIFO_CACHE1_METHOD_0: u32 = 0x003300; // 32 entries, stride 8 (method, data)

pub const PFIFO_INTR_CACHE_ERROR: u32 = 1 << 0;
pub const PFIFO_INTR_RUNOUT: u32 = 1 << 4;
pub const PFIFO_INTR_RUNOUT_OVERFLOW: u32 = 1 << 8;

// ---- PTIMER -------------------------------------------------------------------------------------
pub const PTIMER_INTR_0: u32 = 0x101100;
pub const PTIMER_INTR_EN_0: u32 = 0x101140;
pub const PTIMER_NUMERATOR: u32 = 0x101200;
pub const PTIMER_DENOMINATOR: u32 = 0x101210;
pub const PTIMER_TIME_0: u32 = 0x101400;
pub const PTIMER_TIME_1: u32 = 0x101404;
pub const PTIMER_ALARM_0: u32 = 0x101410;

// ---- PGRAPH -------------------------------------------------------------------------------------
pub const PGRAPH_DEBUG_0: u32 = 0x400080;
pub const PGRAPH_DEBUG_1: u32 = 0x400084;
pub const PGRAPH_DEBUG_2: u32 = 0x400088;
pub const PGRAPH_INTR_0: u32 = 0x400100;
pub const PGRAPH_INTR_1: u32 = 0x400104;
pub const PGRAPH_INTR_EN_0: u32 = 0x400140;
pub const PGRAPH_INTR_EN_1: u32 = 0x400144;
pub const PGRAPH_CTX_SWITCH: u32 = 0x400180;
pub const PGRAPH_CTX_CONTROL: u32 = 0x400190;
pub const PGRAPH_ABS_UCLIP_XMIN: u32 = 0x400460;
pub const PGRAPH_ABS_UCLIP_XMAX: u32 = 0x400464;
pub const PGRAPH_ABS_UCLIP_YMIN: u32 = 0x400468;
pub const PGRAPH_ABS_UCLIP_YMAX: u32 = 0x40046C;
pub const PGRAPH_PATT_COLOR0_0: u32 = 0x400600;
pub const PGRAPH_ROP3: u32 = 0x400624;
pub const PGRAPH_PLANE_MASK: u32 = 0x400628;
pub const PGRAPH_CHROMA: u32 = 0x40062C;
pub const PGRAPH_BETA: u32 = 0x400630;
pub const PGRAPH_CANVAS_MISC: u32 = 0x400634;
pub const PGRAPH_DMA: u32 = 0x400680;
pub const PGRAPH_NOTIFY: u32 = 0x400684;
pub const PGRAPH_CANVAS_MIN: u32 = 0x400688;
pub const PGRAPH_CANVAS_MAX: u32 = 0x40068C;
pub const PGRAPH_CLIP_MISC: u32 = 0x4006A0;
pub const PGRAPH_MISC: u32 = 0x4006A4;
pub const PGRAPH_TRAPPED_ADDR: u32 = 0x4006A8;
pub const PGRAPH_TRAPPED_DATA: u32 = 0x4006AC;
pub const PGRAPH_STATUS: u32 = 0x4006B0;

pub const PGRAPH_INTR_CONTEXT_SWITCH: u32 = 1 << 4;
pub const PGRAPH_INTR_VBLANK: u32 = 1 << 8;
pub const PGRAPH_INTR_RANGE: u32 = 1 << 12;
pub const PGRAPH_INTR_METHOD_COUNT: u32 = 1 << 16;
pub const PGRAPH_INTR_SOFTWARE: u32 = 1 << 20;
pub const PGRAPH_INTR_COMPLEX_CLIP: u32 = 1 << 24;
pub const PGRAPH_INTR_NOTIFY: u32 = 1 << 28;

/// First PGRAPH method window (`device << 16`; devices 0x41..0x5E).
pub const PGRAPH_METHOD_WINDOWS: u32 = 0x410000;
pub const PGRAPH_METHOD_WINDOWS_END: u32 = 0x5FFFFF;

// ---- PFB ----------------------------------------------------------------------------------------
pub const PFB_BOOT_0: u32 = 0x600000;
pub const PFB_DELAY_0: u32 = 0x600040;
pub const PFB_DEBUG_0: u32 = 0x600080;
pub const PFB_GREEN_0: u32 = 0x6000C0;
pub const PFB_CONFIG_0: u32 = 0x600200;
pub const PFB_CONFIG_1: u32 = 0x600204;
pub const PFB_START: u32 = 0x600400;
pub const PFB_HOR_FRNT_PORCH: u32 = 0x600500;
pub const PFB_HOR_SYNC_WIDTH: u32 = 0x600510;
pub const PFB_HOR_BACK_PORCH: u32 = 0x600520;
pub const PFB_HOR_DISP_WIDTH: u32 = 0x600530;
pub const PFB_VER_FRNT_PORCH: u32 = 0x600540;
pub const PFB_VER_SYNC_WIDTH: u32 = 0x600550;
pub const PFB_VER_BACK_PORCH: u32 = 0x600560;
pub const PFB_VER_DISP_WIDTH: u32 = 0x600570;

// ---- PRAM / PAUTH / PEXTDEV ---------------------------------------------------------------------
pub const PRAM_CONFIG_0: u32 = 0x602200;
pub const PAUTH_DEBUG_0: u32 = 0x605080;
pub const PAUTH_CHIP_TOKEN_0: u32 = 0x605400;
pub const PAUTH_CHIP_TOKEN_1: u32 = 0x605404;
pub const PAUTH_PASSWD_0: u32 = 0x605800;
pub const PEXTDEV_BOOT_0: u32 = 0x608000;

// ---- USER (channel) space -------------------------------------------------------------------------
/// One channel is 64 KB: 8 subchannels x 8 KB.
pub const USER_CHANNEL_STRIDE: u32 = 0x10000;
pub const USER_SUBCHANNEL_STRIDE: u32 = 0x2000;
pub const USER_OBJECT: u32 = 0x00;
pub const USER_FREE: u32 = 0x10;
pub const USER_PASSWORD: u32 = 0x20; // 0x20..0x2F, never to be written (programming-model §F)
pub const USER_PUSH: u32 = 0x30;
pub const USER_POP: u32 = 0x34;

// ---- Hardware graphics classes (PGRAPH device = 0x40 + class) -----------------------------------
pub const CLASS_BETA: u8 = 0x01;
pub const CLASS_ROP: u8 = 0x02;
pub const CLASS_CHROMA: u8 = 0x03;
pub const CLASS_PLANE: u8 = 0x04;
pub const CLASS_CLIP: u8 = 0x05;
pub const CLASS_PATTERN: u8 = 0x06;
pub const CLASS_POINT: u8 = 0x08;
pub const CLASS_LINE: u8 = 0x09;
pub const CLASS_LIN: u8 = 0x0A;
pub const CLASS_TRIANGLE: u8 = 0x0B;
pub const CLASS_RECT: u8 = 0x0C;
pub const CLASS_BTM: u8 = 0x0D;
pub const CLASS_QTM: u8 = 0x0E;
pub const CLASS_BLIT: u8 = 0x10;
pub const CLASS_IFC: u8 = 0x11;
pub const CLASS_BITMAP: u8 = 0x12;
pub const CLASS_IMAGE_FROM_MEM: u8 = 0x13;
pub const CLASS_IMAGE_TO_MEM: u8 = 0x14;
pub const CLASS_BTMB: u8 = 0x1D;
pub const CLASS_QTMB: u8 = 0x1E;

/// RAMHT/CACHE1_CTX context word fields (programming-model §E.3-E.4).
pub const CTX_DEVICE_SHIFT: u32 = 16;
pub const CTX_DEVICE_MASK: u32 = 0x7F;
pub const CTX_PATCH_CONFIG_MASK: u32 = 0x1F;
/// Bit 5: `NV1_PGRAPH_CTX_SWITCH_CHROMA_KEY` (nv1_ref.h). The 2.30 D3D HAL sets it on every
/// texture object (keyed QTM 0x014E80B0 and lit QTMB 0x015E80BB alike); the key only acts
/// while `PGRAPH_CHROMA` has its alpha bit (30) set, which the RM loads with the keyed patch.
pub const CTX_CHROMA_KEY: u32 = 1 << 5;
/// The RM's name for the same bit on beta patches (kept for the existing tests).
pub const CTX_BETA_MAXIMUM: u32 = CTX_CHROMA_KEY;
pub const CTX_USER_CLIP: u32 = 1 << 7;
pub const CTX_NOTIFY: u32 = 1 << 8;
pub const CTX_COLOR_BUFFER_SHIFT: u32 = 9;
pub const CTX_PATCH_ID: u32 = 1 << 15;
