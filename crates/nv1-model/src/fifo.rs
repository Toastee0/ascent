//! PFIFO: the CACHE1 command queue, its Gray-code pointers, and RAMHT object lookup.
//!
//! Model: every write to a channel's USER space becomes a (subchannel, method, data) entry in
//! CACHE1. The puller drains CACHE1 immediately: method 0 binds an object by looking its handle
//! up in RAMHT; other methods go to PGRAPH for the bound hardware object. Anything the hardware
//! can't handle (unknown handle, software object) raises CACHE_ERROR and stalls the puller with
//! the entry still queued, which is exactly where NVIDIA's resource manager picks it up
//! (programming-model §E.4).

use crate::regs::*;

pub const CACHE1_SLOTS: u32 = 32;

/// 5-bit binary-reflected Gray code, as used by the CACHE1 PUT/GET pointers.
pub fn gray(n: u32) -> u32 {
    let n = n & 0x1F;
    n ^ (n >> 1)
}

pub fn ungray(g: u32) -> u32 {
    let mut n = g & 0x1F;
    n ^= n >> 1;
    n ^= n >> 2;
    n ^= n >> 4;
    n & 0x1F
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Entry {
    /// `subchannel << 13 | method offset` (CACHE1_METHOD layout).
    pub method: u32,
    pub data: u32,
}

impl Entry {
    pub fn subchannel(&self) -> usize {
        ((self.method >> 13) & 7) as usize
    }
    pub fn offset(&self) -> u32 {
        self.method & 0x1FFC
    }
}

pub struct Pfifo {
    pub intr: u32,
    pub intr_en: u32,
    pub config: u32,
    pub caches: u32,
    pub delay: u32,
    pub debug: u32,
    pub push0: u32,
    pub push1: u32, // CHID
    pub pull0: u32,
    pub pull1: u32,
    /// Gray-coded slot indices (register value = index << 2).
    pub put: u32,
    pub get: u32,
    pub slots: [Entry; CACHE1_SLOTS as usize],
    pub ctx: [u32; 8],
    pub runout_put: u32,
    pub runout_get: u32,
    pub device: [u32; 128],
    /// Puller stopped on a CACHE_ERROR until software clears the interrupt.
    pub stalled: bool,
    /// CACHE0: the one-entry cache NVIDIA's RM uses to inject a method into PGRAPH itself
    /// (`fifoResend_`). Registers: PUSH0/PUSH1/PULL0/PULL1, PUT/GET (bit 2 = slot), CTX,
    /// METHOD/DATA.
    pub c0_push0: u32,
    pub c0_push1: u32,
    pub c0_pull0: u32,
    pub c0_pull1: u32,
    pub c0_put: u32,
    pub c0_get: u32,
    pub c0_ctx: u32,
    pub c0_entry: Entry,
}

impl Pfifo {
    pub fn new() -> Pfifo {
        Pfifo {
            intr: 0,
            intr_en: 0,
            config: 0,
            caches: 0,
            delay: 0,
            debug: 0,
            push0: 0,
            push1: 0,
            pull0: 0,
            pull1: 0,
            put: 0,
            get: 0,
            slots: [Entry::default(); CACHE1_SLOTS as usize],
            ctx: [0; 8],
            runout_put: 0,
            runout_get: 0,
            device: [0; 128],
            stalled: false,
            c0_push0: 0,
            c0_push1: 0,
            c0_pull0: 0,
            c0_pull1: 0,
            c0_put: 0,
            c0_get: 0,
            c0_ctx: 0,
            c0_entry: Entry { method: 0, data: 0 },
        }
    }

    pub fn count(&self) -> u32 {
        ungray(self.put).wrapping_sub(ungray(self.get)) & 0x1F
    }

    pub fn is_empty(&self) -> bool {
        self.put == self.get
    }

    /// Free bytes reported at USER+0x10. One slot always stays empty, so an idle FIFO reports
    /// 31 x 4 = 124 bytes, NVTR's NV_GUARANTEED_FIFO_SIZE.
    // UNVERIFIED: how CONFIG_0 FREE_LIE (252/508/1020 bytes) combines with the real count.
    pub fn free_bytes(&self) -> u32 {
        let real = (CACHE1_SLOTS - 1 - self.count()) * 4;
        match self.config & 3 {
            0 => real,
            n => {
                let lie = (128u32 << n) - 4;
                lie - self.count() * 4
            }
        }
    }

    pub fn enqueue(&mut self, e: Entry) -> bool {
        if self.count() >= CACHE1_SLOTS - 1 {
            return false;
        }
        self.slots[self.put as usize] = e;
        self.put = gray(ungray(self.put) + 1);
        true
    }

    pub fn head(&self) -> Option<Entry> {
        if self.is_empty() {
            None
        } else {
            Some(self.slots[self.get as usize])
        }
    }

    pub fn advance_get(&mut self) {
        self.get = gray(ungray(self.get) + 1);
    }

    pub fn pending(&self) -> bool {
        self.intr & self.intr_en != 0
    }

    pub fn read(&self, addr: u32) -> Option<u32> {
        Some(match addr {
            PFIFO_DELAY_0 => self.delay,
            PFIFO_DEBUG_0 => self.debug | if self.stalled { 1 << 4 } else { 0 },
            PFIFO_INTR_0 => self.intr,
            PFIFO_INTR_EN_0 => self.intr_en,
            PFIFO_CONFIG_0 => self.config,
            PFIFO_CACHES => self.caches,
            PFIFO_RUNOUT_STATUS => 0x10, // LOW_MARK empty: runout is never used
            PFIFO_RUNOUT_PUT => self.runout_put,
            PFIFO_RUNOUT_GET => self.runout_get,
            PFIFO_CACHE1_PUSH0 => self.push0,
            PFIFO_CACHE0_PUSH0 => self.c0_push0,
            PFIFO_CACHE0_PUSH1 => self.c0_push1,
            PFIFO_CACHE0_PULL0 => self.c0_pull0,
            PFIFO_CACHE0_PULL1 => self.c0_pull1,
            PFIFO_CACHE0_PUT => self.c0_put,
            PFIFO_CACHE0_GET => self.c0_get,
            PFIFO_CACHE0_CTX => self.c0_ctx,
            PFIFO_CACHE0_METHOD => self.c0_entry.method,
            PFIFO_CACHE0_DATA => self.c0_entry.data,
            // LOW_MARK (bit 4) = empty, HIGH_MARK (bit 8) = full.
            PFIFO_CACHE0_STATUS => if self.c0_put == self.c0_get { 1 << 4 } else { 1 << 8 },
            PFIFO_CACHE1_PUSH1 => self.push1,
            PFIFO_CACHE1_PULL0 => self.pull0,
            PFIFO_CACHE1_PULL1 => self.pull1,
            PFIFO_CACHE1_PUT => self.put << 2,
            PFIFO_CACHE1_GET => self.get << 2,
            PFIFO_CACHE1_STATUS => {
                let mut s = 0;
                if self.is_empty() {
                    s |= 1 << 4;
                }
                if self.count() >= CACHE1_SLOTS - 1 {
                    s |= 1 << 8;
                }
                s
            }
            a if (PFIFO_DEVICE_0..PFIFO_DEVICE_0 + 0x200).contains(&a) => self.device[((a - PFIFO_DEVICE_0) >> 2) as usize],
            a if (PFIFO_CACHE1_CTX_0..PFIFO_CACHE1_CTX_0 + 0x80).contains(&a) => self.ctx[((a - PFIFO_CACHE1_CTX_0) >> 4) as usize & 7],
            a if (PFIFO_CACHE1_METHOD_0..PFIFO_CACHE1_METHOD_0 + 0x100).contains(&a) => {
                let e = self.slots[((a - PFIFO_CACHE1_METHOD_0) >> 3) as usize];
                if a & 4 == 0 {
                    e.method
                } else {
                    e.data
                }
            }
            _ => return None,
        })
    }

    /// Returns false for addresses the model keeps as plain storage.
    pub fn write(&mut self, addr: u32, v: u32) -> bool {
        match addr {
            PFIFO_DELAY_0 => self.delay = v,
            PFIFO_DEBUG_0 => self.debug = v,
            PFIFO_INTR_0 => {
                self.intr &= !v;
                if v & PFIFO_INTR_CACHE_ERROR != 0 {
                    self.stalled = false;
                }
            }
            PFIFO_INTR_EN_0 => self.intr_en = v,
            PFIFO_CONFIG_0 => self.config = v,
            PFIFO_CACHES => self.caches = v,
            PFIFO_RUNOUT_PUT => self.runout_put = v,
            PFIFO_RUNOUT_GET => self.runout_get = v,
            PFIFO_CACHE1_PUSH0 => self.push0 = v,
            PFIFO_CACHE0_PUSH0 => self.c0_push0 = v,
            PFIFO_CACHE0_PUSH1 => self.c0_push1 = v & 0x7F,
            PFIFO_CACHE0_PULL0 => self.c0_pull0 = v & 1,
            PFIFO_CACHE0_PULL1 => self.c0_pull1 = v,
            PFIFO_CACHE0_PUT => self.c0_put = v & 4,
            PFIFO_CACHE0_GET => self.c0_get = v & 4,
            PFIFO_CACHE0_CTX => self.c0_ctx = v,
            PFIFO_CACHE0_METHOD => self.c0_entry.method = v,
            PFIFO_CACHE0_DATA => self.c0_entry.data = v,
            PFIFO_CACHE1_PUSH1 => self.push1 = v & 0x7F,
            PFIFO_CACHE1_PULL0 => self.pull0 = v & 1,
            PFIFO_CACHE1_PULL1 => self.pull1 = v,
            PFIFO_CACHE1_PUT => self.put = (v >> 2) & 0x1F,
            PFIFO_CACHE1_GET => self.get = (v >> 2) & 0x1F,
            a if (PFIFO_DEVICE_0..PFIFO_DEVICE_0 + 0x200).contains(&a) => self.device[((a - PFIFO_DEVICE_0) >> 2) as usize] = v,
            a if (PFIFO_CACHE1_CTX_0..PFIFO_CACHE1_CTX_0 + 0x80).contains(&a) => self.ctx[((a - PFIFO_CACHE1_CTX_0) >> 4) as usize & 7] = v,
            a if (PFIFO_CACHE1_METHOD_0..PFIFO_CACHE1_METHOD_0 + 0x100).contains(&a) => {
                let e = &mut self.slots[((a - PFIFO_CACHE1_METHOD_0) >> 3) as usize];
                if a & 4 == 0 {
                    e.method = v;
                } else {
                    e.data = v;
                }
            }
            _ => return false,
        }
        true
    }
}

/// RAMHT hash for a handle in a channel (programming-model §E.4).
pub fn ramht_hash(handle: u32, chid: u32) -> u32 {
    ((handle ^ (handle >> 8) ^ (handle >> 16) ^ (handle >> 24)) & 0xFF) ^ (chid & 0x7F)
}

/// Entries per hash bucket for a PRAM_CONFIG_0 value (2, 4, 8 or 16).
pub fn ramht_depth(pram_config: u32) -> u32 {
    2 << (pram_config & 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_code_cycles_through_all_slots() {
        let mut seen = [false; 32];
        let mut g = 0;
        for _ in 0..32 {
            assert!(!seen[g as usize]);
            seen[g as usize] = true;
            let n = gray(ungray(g) + 1);
            assert_eq!((g ^ n).count_ones(), 1, "one bit changes per step");
            g = n;
        }
        assert_eq!(g, 0);
    }

    #[test]
    fn free_count_reports_124_when_idle() {
        let mut f = Pfifo::new();
        assert_eq!(f.free_bytes(), 124);
        assert!(f.enqueue(Entry { method: 0x304, data: 1 }));
        assert_eq!(f.free_bytes(), 120);
        for _ in 0..30 {
            assert!(f.enqueue(Entry::default()));
        }
        assert_eq!(f.free_bytes(), 0);
        assert!(!f.enqueue(Entry::default()));
    }
}
