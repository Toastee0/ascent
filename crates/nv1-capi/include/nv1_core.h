/* C ABI of the Ascent NV1 emulation core (crates/nv1-capi, Rust staticlib libnv1_capi.a).
 * All functions must be called from one thread. VRAM is owned by the caller and passed per call;
 * its length must be a power of two. Addresses are BAR0 offsets (0 .. 0x1FFFFFF). */
#ifndef NV1_CORE_H
#define NV1_CORE_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct Nv1Core Nv1Core;

/* boot0 = 0 selects the default PMC_BOOT_0 (STG-2000 rev B). */
Nv1Core *nv1_core_new(uint32_t vram_size, uint32_t boot0);
void     nv1_core_free(Nv1Core *c);
void     nv1_core_reset(Nv1Core *c);
uint32_t nv1_core_read32(Nv1Core *c, uint32_t addr, uint8_t *vram, uint32_t vram_len);
void     nv1_core_write32(Nv1Core *c, uint32_t addr, uint32_t val, uint8_t *vram, uint32_t vram_len);
int32_t  nv1_core_irq(Nv1Core *c);                   /* PCI INTA level */
void     nv1_core_vblank(Nv1Core *c, int32_t start);  /* 1 = vblank start, 0 = end */
void     nv1_core_advance_ns(Nv1Core *c, uint64_t ns);
int32_t  nv1_core_take_dirty(Nv1Core *c, uint32_t *lo, uint32_t *hi); /* VRAM [lo,hi) changed */
void     nv1_core_display(Nv1Core *c, uint32_t out[5]);  /* start, pitch, width, height, bpp */
void     nv1_core_stats(Nv1Core *c, uint64_t out[7]);
/* Host memory for PDMA (DMA context objects): physical address, buffer, length. */
typedef void (*nv1_mem_fn)(void *ctx, uint32_t addr, uint8_t *buf, uint32_t len);
void     nv1_core_set_sysmem(Nv1Core *c, void *ctx, nv1_mem_fn read, nv1_mem_fn write);

#ifdef __cplusplus
}
#endif
#endif
