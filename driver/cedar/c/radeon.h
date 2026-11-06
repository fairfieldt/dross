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
#define RADEON_IS_IGP 1
#define CHIP_JUNIPER 2
#define CHIP_CYPRESS 3
#define CHIP_HEMLOCK 4
#define CHIP_BARTS 5
#define DRM_ERROR(...) ((void)0)
#define DRM_INFO(...) ((void)0)
typedef uint32_t u32;
typedef uint64_t u64;
#define R600_RING_TYPE_DMA_INDEX 0
#define R600_WB_DMA_RPTR_OFFSET 0
#define R600_WB_DMA_RING_TEST_OFFSET 4
#define CAYMAN_WB_DMA1_RING_TEST_OFFSET 8
#define RADEON_GPU_PAGE_SHIFT 12
#define CHIP_RV770 1
struct cedar_io {
    void *context;
    u32 (*read)(void *, u32);
    void (*write)(void *, u32, u32);
    void (*delay_us)(void *, u32);
    void (*barrier)(void *);
};
struct radeon_device;
struct radeon_ring {
    struct radeon_device *rdev;
    volatile u32 *ring;
    u64 gpu_addr;
    u32 ring_size, wptr, rptr_offs, idx, saved_wptr, budget;
    bool ready;
};
struct radeon_fence { u64 seq; int ring; };
struct radeon_sync { unsigned unused; };
struct dma_resv { unsigned unused; };
struct radeon_asic { struct { int copy_ring_index, dma_ring_index; } copy; };
struct radeon_device {
    struct cedar_io io;
    struct radeon_ring ring[1];
    struct { bool enabled; volatile u32 *wb; u64 gpu_addr; } wb;
    struct { u64 visible_vram_size, real_vram_size, gtt_start, gtt_end, gtt_size; } mc;
    struct { void *robj; void *ptr; u64 table_addr; bool ready; } gart;
    struct { u64 addr; } dummy_page;
    u32 flags;
    struct { u64 gpu_addr; } fence_drv[1];
    struct radeon_asic *asic;
    u32 usec_timeout, family;
    struct radeon_fence fence;
    struct radeon_asic fixed_asic;
    u64 vram_start, vram_end;
    bool poisoned;
};
#define RREG32(reg) rdev->io.read(rdev->io.context, (reg))
#define WREG32(reg,val) rdev->io.write(rdev->io.context, (reg), (val))
#define udelay(us) rdev->io.delay_us(rdev->io.context, (us))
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
/* Fixed VRAM reservations are already mapped/pinned by the owner. */
static inline int radeon_gart_table_vram_pin(struct radeon_device *d) { return d->gart.ptr ? 0 : -EINVAL; }
#endif
