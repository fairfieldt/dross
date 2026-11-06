/* SPDX-License-Identifier: MIT */
#include "radeon.h"
#include "evergreend.h"

size_t cedar_state_size(void) { return sizeof(struct radeon_device); }
static void barrier(struct radeon_device *rdev) { rdev->io.barrier(rdev->io.context); }
static void flush(struct radeon_device *rdev) {
    barrier(rdev);
    WREG32(HDP_MEM_COHERENCY_FLUSH_CNTL, 1);
    RREG32(HDP_MEM_COHERENCY_FLUSH_CNTL);
    barrier(rdev);
}
int radeon_ring_lock(struct radeon_device *rdev, struct radeon_ring *ring, unsigned count) {
    if (!ring->ready || rdev->poisoned) return -EIO;
    if (count + 8 >= ring->ring_size/4) return -EINVAL;
    /* Each call waits for its fence and rptr before another may submit. */
    if (r600_dma_get_rptr(rdev, ring) != ring->wptr) return -EBUSY;
    ring->saved_wptr = ring->wptr;
    ring->budget = count;
    return 0;
}
void radeon_ring_write(struct radeon_ring *ring, u32 value) {
    /* Imported helpers' packet counts are checked by host execution tests. */
    ring->ring[ring->wptr] = value;
    ring->wptr = (ring->wptr + 1) & (ring->ring_size/4 - 1);
}
void radeon_ring_unlock_commit(struct radeon_device *rdev, struct radeon_ring *ring, bool hdpf) {
    (void)hdpf;
    /* Linux pads DMA commits to eight dwords. Never expose partial packets. */
    while (ring->wptr & 7) radeon_ring_write(ring, DMA_PACKET(DMA_PACKET_NOP, 0, 0));
    flush(rdev);
    r600_dma_set_wptr(rdev, ring);
    RREG32(DMA_RB_WPTR);
}
void radeon_ring_unlock_undo(struct radeon_device *rdev, struct radeon_ring *ring) { (void)rdev; ring->wptr = ring->saved_wptr; }
int radeon_ring_test(struct radeon_device *rdev, unsigned index, struct radeon_ring *ring) { (void)index; return r600_dma_ring_test(rdev, ring); }
int radeon_fence_emit(struct radeon_device *rdev, struct radeon_fence **out, int index) {
    rdev->fence.seq++;
    rdev->fence.ring = index;
    evergreen_dma_fence_ring_emit(rdev, &rdev->fence);
    *out = &rdev->fence;
    return 0;
}
static int wait_idle(struct radeon_device *rdev, u32 seq, bool fence) {
    struct radeon_ring *ring = &rdev->ring[0];
    for (unsigned i = 0; i < rdev->usec_timeout; i++) {
        barrier(rdev);
        if ((!fence || rdev->wb.wb[4] == seq) &&
            r600_dma_get_rptr(rdev, ring) == ring->wptr && (RREG32(DMA_STATUS_REG) & DMA_IDLE)) {
            flush(rdev);
            return 0;
        }
        udelay(1);
    }
    rdev->poisoned = true;
    r600_dma_stop(rdev);
    return -ETIMEDOUT;
}
int cedar_start(struct radeon_device *rdev, const struct cedar_io *io,
                volatile u32 *ring, u64 ring_gpu, volatile u32 *wb, u64 wb_gpu,
                u64 vram_start, u64 vram_end, u32 timeout_us) {
    if (!io || !io->read || !io->write || !io->delay_us || !io->barrier || !ring || !wb ||
        (ring_gpu & 255) || (wb_gpu & 4095) || !timeout_us || timeout_us > 100000 ||
        vram_start >= vram_end || vram_end-vram_start < 20480 || vram_end > (1ull << 40) ||
        ring_gpu < vram_start || ring_gpu > vram_end - 16384 ||
        wb_gpu < vram_start || wb_gpu > vram_end - 4096 ||
        (ring_gpu < wb_gpu + 4096 && wb_gpu < ring_gpu + 16384)) return -EINVAL;
    rdev->io = *io;
    /* Refuse to steal an already-running engine from another owner. */
    if (RREG32(DMA_RB_CNTL) & DMA_RB_ENABLE) return -EBUSY;
    rdev->asic = &rdev->fixed_asic;
    rdev->fixed_asic.copy.copy_ring_index = 0;
    rdev->fixed_asic.copy.dma_ring_index = 0;
    rdev->family = CHIP_RV770;
    rdev->usec_timeout = timeout_us;
    rdev->vram_start = vram_start;
    rdev->vram_end = vram_end;
    rdev->mc.visible_vram_size = rdev->mc.real_vram_size = vram_end-vram_start;
    rdev->ring[0] = (struct radeon_ring){ .rdev=rdev, .ring=ring, .gpu_addr=ring_gpu, .ring_size=16384 };
    rdev->wb.wb = wb;
    rdev->wb.gpu_addr = wb_gpu;
    /* Poll MMIO rptr, avoiding WB-to-host and CPU cache coherency assumptions. */
    rdev->wb.enabled = false;
    rdev->fence_drv[0].gpu_addr = wb_gpu + 16;
    rdev->fence.seq = 0;
    rdev->poisoned = false;
    wb[4] = 0;
    /* Upstream AGP helper is cache/TLB physical-address setup only: no PCI,
     * host DMA, GART allocation, reset, display, or clock changes. */
    cedar_local_vm(rdev);
    WREG32(MC_VM_SYSTEM_APERTURE_LOW_ADDR, vram_start >> 12);
    WREG32(MC_VM_SYSTEM_APERTURE_HIGH_ADDR, (vram_end-1) >> 12);
    WREG32(MC_VM_SYSTEM_APERTURE_DEFAULT_ADDR, wb_gpu >> 12);
    WREG32(DMA_CNTL, RREG32(DMA_CNTL) & ~(TRAP_ENABLE | SEM_INCOMPLETE_INT_ENABLE | SEM_WAIT_INT_ENABLE));
    flush(rdev);
    int result = r600_dma_resume(rdev);
    if (!result) result = wait_idle(rdev, 0, false);
    if (result) { rdev->poisoned = true; r600_dma_stop(rdev); }
    return result;
}
static bool valid_copy_range(struct radeon_device *rdev, u64 addr, u32 bytes) {
    if (addr < rdev->vram_start || addr > rdev->vram_end || bytes > rdev->vram_end-addr) return false;
    u64 ring = rdev->ring[0].gpu_addr, wb = rdev->wb.gpu_addr;
    return !(addr < ring+16384 && ring < addr+bytes) && !(addr < wb+4096 && wb < addr+bytes);
}
int cedar_copy_pages(struct radeon_device *rdev, u64 src, u64 dst, u32 pages) {
    /* A submission is at most 1 MiB; caller splits larger surfaces. No GPU
     * waits for host events, semaphores, cross-process fences, or interrupts. */
    if (!pages || pages > 256 || ((src|dst)&4095)) return -EINVAL;
    u32 bytes = pages << 12;
    if (!valid_copy_range(rdev,src,bytes) || !valid_copy_range(rdev,dst,bytes) ||
        (src < dst+bytes && dst < src+bytes)) return -EINVAL;
    if (rdev->poisoned) return -EIO;
    flush(rdev);
    struct radeon_fence *fence = evergreen_copy_dma(rdev,src,dst,pages,NULL);
    if (IS_ERR(fence)) return PTR_ERR(fence);
    return wait_idle(rdev, (u32)fence->seq, true);
}
int cedar_stop(struct radeon_device *rdev) {
    if (!rdev->asic) return 0;
    int result = wait_idle(rdev, 0, false);
    r600_dma_stop(rdev);
    barrier(rdev);
    return result;
}
