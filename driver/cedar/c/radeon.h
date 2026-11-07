/* SPDX-License-Identifier: MIT */
#ifndef CEDAR_RADEON_H
#define CEDAR_RADEON_H
/* Freestanding subset of the existing shim LKPI contract. Full lkpi.h needs
 * pthread/libc; this target has neither. MMIO and delays belong to the owner. */
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#undef __BIG_ENDIAN
#define EINVAL 22
#define EBUSY 16
#define ETIMEDOUT 110
#define EIO 5
#define upper_32_bits(n) ((uint32_t)((uint64_t)(n) >> 32))
#define lower_32_bits(n) ((uint32_t)(n))
#define DIV_ROUND_UP(n,d) (((n)+(d)-1)/(d))
#define ERR_PTR(e) ((void *)(intptr_t)(e))
#define IS_ERR(p) ((uintptr_t)(p) >= (uintptr_t)-4095)
#define PTR_ERR(p) ((int)(intptr_t)(p))
#define cpu_to_le32(v) (v)
#define le32_to_cpu(v) (v)
#define dev_err(...) ((void)0)
#define pr_warn(...) ((void)0)
#define __iomem
#define writeq(v,p) (*(volatile uint64_t *)(p) = (v))
/* Linux v6.12 radeon.h:599-603,847-851. */
#define RADEON_GART_PAGE_VALID (1 << 0)
#define RADEON_GART_PAGE_READ (1 << 1)
#define RADEON_GART_PAGE_WRITE (1 << 2)
#define RADEON_GART_PAGE_SNOOP (1 << 3)
#define R600_PTE_VALID (1 << 0)
#define R600_PTE_SYSTEM (1 << 1)
#define R600_PTE_SNOOPED (1 << 2)
#define R600_PTE_READABLE (1 << 5)
#define R600_PTE_WRITEABLE (1 << 6)
#include "radeon_family.h"
/* Linux uapi radeon_drm.h. */
#define RADEON_TILING_EG_BANKW_SHIFT 8
#define RADEON_TILING_EG_BANKW_MASK 0xf
#define RADEON_TILING_EG_BANKH_SHIFT 12
#define RADEON_TILING_EG_BANKH_MASK 0xf
#define RADEON_TILING_EG_MACRO_TILE_ASPECT_SHIFT 16
#define RADEON_TILING_EG_MACRO_TILE_ASPECT_MASK 0xf
#define RADEON_TILING_EG_TILE_SPLIT_SHIFT 24
#define RADEON_TILING_EG_TILE_SPLIT_MASK 0xf
#define RADEON_TILING_EG_STENCIL_TILE_SPLIT_SHIFT 28
#define RADEON_TILING_EG_STENCIL_TILE_SPLIT_MASK 0xf
#define DRM_ERROR(...) ((void)0)
#define DRM_INFO(...) ((void)0)
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
typedef uint32_t uint32_t_;
#define RADEON_RING_TYPE_GFX_INDEX 0
#define R600_RING_TYPE_DMA_INDEX 3
#define CAYMAN_RING_TYPE_CP1_INDEX 1
#define CAYMAN_RING_TYPE_CP2_INDEX 2
#define CAYMAN_RING_TYPE_DMA1_INDEX 4
#define RADEON_NUM_RINGS 5
#define R600_WB_DMA_RPTR_OFFSET 0
#define R600_WB_IH_WPTR_OFFSET 2048
#define RADEON_WB_SCRATCH_OFFSET 0
#define RADEON_WB_CP_RPTR_OFFSET 1024
#define R600_WB_EVENT_OFFSET 3072
#define RADEON_GPU_PAGE_SIZE 4096
#define EVERGREEN_PFP_UCODE_SIZE 1120
#define EVERGREEN_PM4_UCODE_SIZE 1376
#define EVERGREEN_RLC_UCODE_SIZE 768
#define CAYMAN_RLC_UCODE_SIZE 1024
#define ARUBA_RLC_UCODE_SIZE 1536
#define R600_WB_DMA_RING_TEST_OFFSET 4
#define CAYMAN_WB_DMA1_RING_TEST_OFFSET 8
#define RADEON_GPU_PAGE_SHIFT 12
struct cedar_io {
    void *context;
    u32 (*read)(void *, u32);
    void (*write)(void *, u32, u32);
    void (*delay_us)(void *, u32);
    void (*barrier)(void *);
    u32 (*wait_irq)(void *, u32);
};
typedef struct { int value; } atomic_t;
static inline int atomic_read(const atomic_t *a) { return a->value; }
struct radeon_device;
struct radeon_ring {
    struct radeon_device *rdev;
    volatile u32 *ring;
    u64 gpu_addr;
    u32 ring_size, ptr_mask, wptr, rptr_offs, idx, saved_wptr, budget, align_mask, nop, rptr_save_reg;
    u64 next_rptr_gpu_addr;
    bool ready;
};
struct radeon_ih {
    volatile u32 *ring;
    u32 ring_size, ptr_mask, rptr;
    u64 gpu_addr;
    bool enabled;
};
struct firmware { const u8 *data; };
struct radeon_ib { int ring; u64 gpu_addr; u32 length_dw; u32 *ptr; bool is_const_ib; };
struct radeon_fence { u64 seq; int ring; };
struct pci_dev { u16 device; };
struct radeon_sync { unsigned unused; };
struct dma_resv { unsigned unused; };
struct radeon_asic { struct { int copy_ring_index, dma_ring_index; } copy; };
struct radeon_device {
    struct cedar_io io;
    struct radeon_ring ring[RADEON_NUM_RINGS];
    struct { bool enabled, use_event; volatile u32 *wb; u64 gpu_addr; } wb;
    struct { u64 visible_vram_size, real_vram_size, gtt_start, gtt_end, gtt_size; } mc;
    struct { void *robj; void *ptr; u64 table_addr; u32 table_size; bool ready; } gart;
    struct { u64 addr; } dummy_page;
    u32 flags;
    struct { u64 gpu_addr; u32 scratch_reg; } fence_drv[RADEON_NUM_RINGS];
    struct radeon_ih ih;
    struct {
        bool installed;
        atomic_t ring_int[RADEON_NUM_RINGS];
        bool crtc_vblank_int[6], hpd[6], afmt[6], dpm_thermal;
        atomic_t pflip[6];
        struct { struct { u32 disp_int[6], grph_int[6], afmt_status[6]; } evergreen; } stat_regs;
    } irq;
    struct { struct { u32 num_ses, max_pipes, max_tile_pipes, max_simds, max_backends, max_gprs, max_threads, max_gs_threads,
        max_stack_entries, sx_num_of_sets, sx_max_export_size, sx_max_export_pos_size, sx_max_export_smx_size, max_hw_contexts,
        sq_num_cf_insts, sc_prim_fifo_size, sc_hiz_tile_fifo_size, sc_earlyz_tile_fifo_size, tile_config, backend_map, shader_engine_tile_size,
        mem_row_size_in_kb, mem_max_burst_length_bytes, multi_gpu_tile_size, max_tile_pipes_unused, num_tile_pipes, backend_enable_mask, active_simds; } evergreen;
        struct { u32 max_shader_engines, max_simds_per_se, tile_config; } cayman; } config;
    const struct firmware *rlc_fw, *pfp_fw, *me_fw;
    struct firmware fw[3];
    struct pci_dev *pdev, pdev_id;
    struct { u32 cp, dma, other, missed; } irqs;
    struct { u64 save_restore_gpu_addr, clear_state_gpu_addr; } rlc;
    int num_crtc;
    bool msi_enabled, irq_wait, gfx_initialized;
    struct radeon_asic *asic;
    u32 usec_timeout, family;
    struct radeon_fence fences[RADEON_NUM_RINGS];
    struct radeon_asic fixed_asic;
    u64 vram_start, vram_end;
    bool poisoned;
};
/* Linux's r100_mm_rreg/wreg: registers past the BAR go through MM_INDEX/MM_DATA. */
#define CEDAR_RMMIO_BYTES 0x20000u
static inline u32 cedar_rreg(struct radeon_device *rdev, u32 reg) {
    if (reg < CEDAR_RMMIO_BYTES) return rdev->io.read(rdev->io.context, reg);
    rdev->io.write(rdev->io.context, 0, reg);
    return rdev->io.read(rdev->io.context, 4);
}
static inline void cedar_wreg(struct radeon_device *rdev, u32 reg, u32 value) {
    if (reg < CEDAR_RMMIO_BYTES) { rdev->io.write(rdev->io.context, reg, value); return; }
    rdev->io.write(rdev->io.context, 0, reg);
    rdev->io.write(rdev->io.context, 4, value);
}
#define RREG32(reg) cedar_rreg(rdev, (reg))
#define WREG32(reg,val) cedar_wreg(rdev, (reg), (val))
#define udelay(us) rdev->io.delay_us(rdev->io.context, (us))
/* Firmware images have no alignment guarantee. */
static inline u32 __be32_to_cpu_load(const u32 *p) { const u8 *b = (const u8 *)p; return (u32)b[0] << 24 | (u32)b[1] << 16 | (u32)b[2] << 8 | b[3]; }
#define be32_to_cpup __be32_to_cpu_load
#define __be32 u32
#define mdelay(ms) udelay((ms)*1000)
#define ARRAY_SIZE(a) (sizeof(a)/sizeof((a)[0]))
#define WARN(c, ...) ((void)(c))
#define DRM_DEBUG(...) ((void)0)
#define WREG32_P(reg, val, mask) do { u32 tmp_ = RREG32(reg); tmp_ &= (mask); tmp_ |= ((val) & ~(mask)); WREG32(reg, tmp_); } while (0)
#define WREG32_AND(reg, and) WREG32_P(reg, 0, and)
#define WREG32_OR(reg, or) WREG32_P(reg, or, ~(or))
#define ASIC_IS_DCE5(rdev) ((rdev)->family >= CHIP_BARTS)
#define pci_set_master(pdev) ((void)(pdev))
#define dev_warn(...) ((void)0)
static inline unsigned order_base_2(unsigned v) { unsigned r=0; while ((1u<<r)<v) r++; return r; }
static inline void radeon_ttm_set_active_vram_size(struct radeon_device *rdev, u64 size) { (void)rdev; (void)size; }
/* There is one caller and one ring, with synchronous completion, so no TTM
 * reservation objects or cross-ring dependencies are accepted by this API. */
static inline void radeon_sync_create(struct radeon_sync *s) { (void)s; }
static inline void radeon_sync_free(struct radeon_device *d, struct radeon_sync *s, struct radeon_fence *f) { (void)d;(void)s;(void)f; }
static inline void radeon_sync_resv(struct radeon_device *d, struct radeon_sync *s, struct dma_resv *r, bool b) { (void)d;(void)s;(void)r;(void)b; }
static inline void radeon_sync_rings(struct radeon_device *d, struct radeon_sync *s, int i) { (void)d;(void)s;(void)i; }
int radeon_ring_lock(struct radeon_device *, struct radeon_ring *, unsigned);
void radeon_ring_write(struct radeon_ring *, u32);
void radeon_ring_unlock_commit(struct radeon_device *, struct radeon_ring *, bool);
void radeon_ring_unlock_undo(struct radeon_device *, struct radeon_ring *);
int radeon_ring_test(struct radeon_device *, unsigned, struct radeon_ring *);
int radeon_fence_emit(struct radeon_device *, struct radeon_fence **, int);
int r600_dma_ring_test(struct radeon_device *, struct radeon_ring *);
u32 r600_dma_get_rptr(struct radeon_device *, struct radeon_ring *);
void r600_dma_set_wptr(struct radeon_device *, struct radeon_ring *);
int r600_dma_resume(struct radeon_device *);
void r600_dma_stop(struct radeon_device *);
void evergreen_dma_fence_ring_emit(struct radeon_device *, struct radeon_fence *);
struct radeon_fence *evergreen_copy_dma(struct radeon_device *, u64, u64, unsigned, struct dma_resv *);
void cedar_local_vm(struct radeon_device *);
int cedar_upstream_gart_enable(struct radeon_device *);
void evergreen_pcie_gart_tlb_flush(struct radeon_device *);
u64 rs600_gart_get_page_entry(u64, u32);
void rs600_gart_set_page(struct radeon_device *, unsigned, u64);
void r600_rlc_stop(struct radeon_device *);
void r600_ih_ring_init(struct radeon_device *, unsigned);
int r600_irq_init(struct radeon_device *);
void r600_disable_interrupts(struct radeon_device *);
int evergreen_rlc_resume(struct radeon_device *);
void evergreen_disable_interrupt_state(struct radeon_device *);
int evergreen_irq_set(struct radeon_device *);
void evergreen_irq_suspend(struct radeon_device *);
u32 cedar_ih_wptr(struct radeon_device *);
void cedar_gfx_init(struct radeon_device *);
int cedar_cp_start(struct radeon_device *);
u32 r600_gfx_get_rptr(struct radeon_device *, struct radeon_ring *);
void r600_gfx_set_wptr(struct radeon_device *, struct radeon_ring *);
int r600_ring_test(struct radeon_device *, struct radeon_ring *);
void r600_fence_ring_emit(struct radeon_device *, struct radeon_fence *);
void r700_cp_stop(struct radeon_device *);
u32 r6xx_remap_render_backend(struct radeon_device *, u32, u32, u32, u32);
void evergreen_ring_ib_execute(struct radeon_device *, struct radeon_ib *);
void evergreen_dma_ring_ib_execute(struct radeon_device *, struct radeon_ib *);
/* Only earlier chips take these branches of the shared upstream code. */
static inline int r600_rlc_resume(struct radeon_device *d) { (void)d; return -EINVAL; }
static inline void r600_disable_interrupt_state(struct radeon_device *d) { (void)d; }
static inline void cayman_cp_int_cntl_setup(struct radeon_device *d, int r, u32 v) { (void)d; (void)r; (void)v; }
/* RCU indirect registers exist only on IGPs, which this engine never serves. */
#define RREG32_RCU(reg) ((void)(reg), 0u)
#define BUG_ON(c) do { if (c) __builtin_trap(); } while (0)
#define R600_CP_RB_RPTR 0x8700
#define R600_CP_RB_WPTR 0xc114
/* Linux v6.12 radeon.h packet types. */
#define RADEON_PACKET_TYPE0 0
#define RADEON_PACKET_TYPE2 2
#define RADEON_PACKET_TYPE3 3
static inline void r600_ih_ring_fini(struct radeon_device *d) { (void)d; }
/* The owner maps and pins the ring in fixed VRAM. */
static inline int r600_ih_ring_alloc(struct radeon_device *d) { return d->ih.ring ? 0 : -EINVAL; }
void radeon_program_register_sequence(struct radeon_device *, const u32 *, const u32);
void radeon_irq_kms_set_irq_n_enabled(struct radeon_device *, u32, u32, bool, const char *, unsigned);
/* Linux reads Max_Read_Request here; firmware's PCI config stays authoritative. */
static inline void evergreen_fix_pci_max_read_req_size(struct radeon_device *d) { (void)d; }
/* The fixed scratch register keeps upstream's ring test unchanged. */
static inline int radeon_scratch_get(struct radeon_device *d, u32 *reg) { (void)d; *reg = 0x8500; return 0; }
static inline void radeon_scratch_free(struct radeon_device *d, u32 reg) { (void)d; (void)reg; }
int r600_count_pipe_bits(uint32_t);
static inline unsigned hweight32(u32 v) { unsigned n = 0; while (v) { v &= v - 1; n++; } return n; }
/* Fixed VRAM reservations are already mapped/pinned by the owner. */
static inline int radeon_gart_table_vram_pin(struct radeon_device *d) { return d->gart.ptr ? 0 : -EINVAL; }
#endif
