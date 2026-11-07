/* SPDX-License-Identifier: MIT */
#include "radeon.h"
#include "evergreend.h"
/* r600d.h conflicts with evergreend.h; these two are shared across the family. */
#define INTERRUPT_CNTL 0x5468
#define IH_REQ_NONSNOOP_EN (1 << 3)

size_t cedar_state_size(void) { return sizeof(struct radeon_device); }
static void barrier(struct radeon_device *rdev) { rdev->io.barrier(rdev->io.context); }
static void flush(struct radeon_device *rdev) {
    barrier(rdev);
    WREG32(HDP_MEM_COHERENCY_FLUSH_CNTL, 1);
    RREG32(HDP_MEM_COHERENCY_FLUSH_CNTL);
    barrier(rdev);
}
static u32 ring_rptr(struct radeon_device *rdev, struct radeon_ring *ring) {
    return ring->idx == R600_RING_TYPE_DMA_INDEX ? r600_dma_get_rptr(rdev, ring) : r600_gfx_get_rptr(rdev, ring);
}
int radeon_ring_lock(struct radeon_device *rdev, struct radeon_ring *ring, unsigned count) {
    if (!ring->ready && ring->idx == R600_RING_TYPE_DMA_INDEX) return -EIO;
    if (rdev->poisoned) return -EIO;
    /* A commit pads to align_mask + 1 dwords and needs one free dword. */
    if (count + ring->align_mask + 2 >= ring->ptr_mask + 1) return -EINVAL;
    /* Each caller waits for its fence, so the ring only holds a finished tail. */
    u32 used = (ring->wptr - ring_rptr(rdev, ring)) & ring->ptr_mask;
    if (used + count + ring->align_mask + 2 > ring->ptr_mask) return -EBUSY;
    ring->saved_wptr = ring->wptr;
    ring->budget = count;
    return 0;
}
void radeon_ring_write(struct radeon_ring *ring, u32 value) {
    /* Imported helpers' packet counts are checked by host execution tests. */
    ring->ring[ring->wptr] = value;
    ring->wptr = (ring->wptr + 1) & ring->ptr_mask;
}
void radeon_ring_unlock_commit(struct radeon_device *rdev, struct radeon_ring *ring, bool hdpf) {
    (void)hdpf;
    /* Linux pads each commit. Never expose partial packets. */
    while (ring->wptr & ring->align_mask) radeon_ring_write(ring, ring->nop);
    flush(rdev);
    if (ring->idx == R600_RING_TYPE_DMA_INDEX) {
        r600_dma_set_wptr(rdev, ring);
        RREG32(DMA_RB_WPTR);
    } else {
        r600_gfx_set_wptr(rdev, ring);
    }
}
void radeon_ring_unlock_undo(struct radeon_device *rdev, struct radeon_ring *ring) { (void)rdev; ring->wptr = ring->saved_wptr; }
void radeon_program_register_sequence(struct radeon_device *rdev, const u32 *registers, const u32 size) {
    /* Linux v6.12 radeon_device.c: triples of register, AND mask, OR value. */
    for (u32 i = 0; i + 2 < size; i += 3) {
        u32 tmp, reg = registers[i], and_mask = registers[i+1], or_mask = registers[i+2];
        if (and_mask == 0xffffffff) tmp = or_mask;
        else { tmp = RREG32(reg); tmp &= ~and_mask; tmp |= or_mask; }
        WREG32(reg, tmp);
    }
}
void radeon_irq_kms_set_irq_n_enabled(struct radeon_device *rdev, u32 reg, u32 mask, bool enable, const char *name, unsigned n) {
    /* Linux v6.12 radeon_irq_kms.c, without its debug log. */
    (void)name; (void)n;
    u32 tmp = RREG32(reg);
    if (!!(tmp & mask) == enable) return;
    if (enable) WREG32(reg, tmp | mask);
    else WREG32(reg, tmp & ~mask);
}
int radeon_ring_test(struct radeon_device *rdev, unsigned index, struct radeon_ring *ring) {
    return index == R600_RING_TYPE_DMA_INDEX ? r600_dma_ring_test(rdev, ring) : r600_ring_test(rdev, ring);
}
int radeon_fence_emit(struct radeon_device *rdev, struct radeon_fence **out, int index) {
    struct radeon_fence *fence = &rdev->fences[index];
    fence->seq++;
    fence->ring = index;
    if (index == R600_RING_TYPE_DMA_INDEX) evergreen_dma_fence_ring_emit(rdev, fence);
    else r600_fence_ring_emit(rdev, fence);
    *out = fence;
    return 0;
}
/* Linux's evergreen_irq_process, for the two sources this engine enables. */
static void process_ih(struct radeon_device *rdev) {
    if (!rdev->ih.enabled) return;
    u32 wptr = cedar_ih_wptr(rdev), rptr = rdev->ih.rptr;
    while (rptr != wptr) {
        do {
            barrier(rdev);
            u32 src = rdev->ih.ring[rptr/4] & 0xff;
            if (src == 224) rdev->irqs.dma++;
            else if (src == 176 || src == 177 || src == 178 || src == 181) rdev->irqs.cp++;
            else rdev->irqs.other++;
            rptr = (rptr + 16) & rdev->ih.ptr_mask;
        } while (rptr != wptr);
        /* Moving rptr re-arms MSI for anything written after this wptr. */
        rdev->ih.rptr = rptr;
        WREG32(IH_RB_RPTR, rptr);
        wptr = cedar_ih_wptr(rdev);
    }
}
static int timed_out(struct radeon_device *rdev) {
    rdev->poisoned = true;
    r600_dma_stop(rdev);
    r700_cp_stop(rdev);
    return -ETIMEDOUT;
}
/* Fences interrupt once interrupts are on. Each wait is bounded; a fence that
 * arrives without its interrupt is counted, and its wait still succeeds. */
static int wait_fence(struct radeon_device *rdev, unsigned index, u32 seq) {
    u32 waited = 0, offset = index == R600_RING_TYPE_DMA_INDEX ? 4 : R600_WB_EVENT_OFFSET/4;
    for (;;) {
        barrier(rdev);
        if ((int32_t)(rdev->wb.wb[offset] - seq) >= 0) {
            /* A fast fence beats its vector; never leave the ring undrained. */
            process_ih(rdev);
            return 0;
        }
        if (waited >= rdev->usec_timeout) return timed_out(rdev);
        if (rdev->irq_wait) {
            u32 left = rdev->usec_timeout - waited, elapsed = rdev->io.wait_irq(rdev->io.context, left);
            waited += elapsed;
            process_ih(rdev);
            barrier(rdev);
            if (elapsed >= left && (int32_t)(rdev->wb.wb[offset] - seq) >= 0) rdev->irqs.missed++;
        } else {
            udelay(1);
            waited++;
        }
    }
}
/* The trap precedes the ring's trailing HDP flush and padding. */
static int wait_idle(struct radeon_device *rdev, u32 seq, bool fence) {
    struct radeon_ring *ring = &rdev->ring[R600_RING_TYPE_DMA_INDEX];
    if (fence) {
        int result = wait_fence(rdev, R600_RING_TYPE_DMA_INDEX, seq);
        if (result) return result;
    }
    for (unsigned i = 0; i < rdev->usec_timeout; i++) {
        barrier(rdev);
        if (r600_dma_get_rptr(rdev, ring) == ring->wptr && (RREG32(DMA_STATUS_REG) & DMA_IDLE)) {
            flush(rdev);
            return 0;
        }
        udelay(1);
    }
    return timed_out(rdev);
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
    rdev->fixed_asic.copy.copy_ring_index = R600_RING_TYPE_DMA_INDEX;
    rdev->fixed_asic.copy.dma_ring_index = R600_RING_TYPE_DMA_INDEX;
    rdev->family = CHIP_CEDAR;
    rdev->num_crtc = 4;
    rdev->pdev_id.device = 0x68f9;
    rdev->pdev = &rdev->pdev_id;
    rdev->usec_timeout = timeout_us;
    rdev->vram_start = vram_start;
    rdev->vram_end = vram_end;
    rdev->mc.visible_vram_size = rdev->mc.real_vram_size = vram_end-vram_start;
    rdev->ring[R600_RING_TYPE_DMA_INDEX] = (struct radeon_ring){ .rdev=rdev, .ring=ring, .gpu_addr=ring_gpu, .ring_size=16384,
        .ptr_mask=4095, .idx=R600_RING_TYPE_DMA_INDEX, .align_mask=7, .nop=DMA_PACKET(DMA_PACKET_NOP, 0, 0) };
    rdev->wb.wb = wb;
    rdev->wb.gpu_addr = wb_gpu;
    /* Poll MMIO rptr, avoiding WB-to-host and CPU cache coherency assumptions. */
    rdev->wb.enabled = false;
    rdev->wb.use_event = true;
    rdev->fence_drv[R600_RING_TYPE_DMA_INDEX].gpu_addr = wb_gpu + 16;
    rdev->fence_drv[RADEON_RING_TYPE_GFX_INDEX].gpu_addr = wb_gpu + R600_WB_EVENT_OFFSET;
    rdev->poisoned = false;
    wb[4] = 0;
    wb[R600_WB_EVENT_OFFSET/4] = 0;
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
    if (rdev->gart.ready && addr >= rdev->mc.gtt_start && addr <= rdev->mc.gtt_end && bytes <= rdev->mc.gtt_end+1-addr) return true;
    if (addr < rdev->vram_start || addr > rdev->vram_end || bytes > rdev->vram_end-addr) return false;
    if (rdev->gart.ptr && addr < rdev->gart.table_addr+rdev->gart.table_size && rdev->gart.table_addr < addr+bytes) return false;
    u64 ring = rdev->ring[R600_RING_TYPE_DMA_INDEX].gpu_addr, wb = rdev->wb.gpu_addr;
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
    if (rdev->ring[RADEON_RING_TYPE_GFX_INDEX].ring) r700_cp_stop(rdev);
    if (rdev->ih.enabled) {
        rdev->irq_wait = false;
        evergreen_irq_suspend(rdev);
    }
    /* Caller must also disable PCI bus mastering before reclaiming RAM. */
    cedar_local_vm(rdev);
    rdev->gart.ready = false;
    barrier(rdev);
    return result;
}

int cedar_map_host(struct radeon_device *rdev, volatile u64 *table, u64 table_gpu, u64 bus, u32 bytes) {
    /* One coherent, contiguous, pinned below-4G buffer. The owner must keep
     * bus mastering disabled until this function succeeds. */
    if (!table || ((uintptr_t)table & 7) || ((table_gpu|bus|bytes) & 4095) || !bytes || bytes > 16*1024*1024 ||
        bus < 4096 || bus >= (1ull<<32) || bytes > (1ull<<32)-bus || rdev->gart.ptr ||
        !valid_copy_range(rdev,table_gpu,32768) || rdev->poisoned) return -EINVAL;
    int result = wait_idle(rdev,0,false);
    if (result) return result;
    rdev->gart.ptr = (void *)table;
    rdev->gart.robj = (void *)table;
    rdev->gart.table_addr = table_gpu;
    rdev->gart.table_size = 32768;
    rdev->mc.gtt_start = 0x10000000;
    rdev->mc.gtt_end = rdev->mc.gtt_start + bytes - 1;
    rdev->mc.gtt_size = bytes;
    rdev->dummy_page.addr = rdev->wb.gpu_addr;
    for (unsigned i=0; i<4096; i++) rs600_gart_set_page(rdev,i,0);
    for (unsigned i=0; i<bytes/4096; i++)
        rs600_gart_set_page(rdev,i,rs600_gart_get_page_entry(bus+(u64)i*4096,
            RADEON_GART_PAGE_VALID|RADEON_GART_PAGE_READ|RADEON_GART_PAGE_WRITE|RADEON_GART_PAGE_SNOOP));
    flush(rdev);
    result = cedar_upstream_gart_enable(rdev);
    u32 response = (RREG32(VM_CONTEXT0_REQUEST_RESPONSE)&RESPONSE_TYPE_MASK)>>RESPONSE_TYPE_SHIFT;
    if (result || response != 1) {
        cedar_local_vm(rdev);
        rdev->gart.ready = false;
        rdev->poisoned = true;
        r600_dma_stop(rdev);
        return result ? result : -ETIMEDOUT;
    }
    return 0;
}

static void gfx_init_once(struct radeon_device *rdev) {
    if (!rdev->gfx_initialized) cedar_gfx_init(rdev);
    rdev->gfx_initialized = true;
}
/* Linux's r600_irq_init sequence with the ring in fixed VRAM. The owner enables
 * MSI and bus mastering first and supplies CEDAR_rlc.bin. */
int cedar_irq_start(struct radeon_device *rdev, const u8 *rlc, volatile u32 *ih, u64 ih_gpu) {
    if (!ih || !rlc || (ih_gpu & 255) || rdev->ih.enabled || rdev->poisoned) return -EINVAL;
    /* Linux's evergreen_startup order: the GFX block's init precedes the IH's. */
    gfx_init_once(rdev);
    if (!rdev->dummy_page.addr) rdev->dummy_page.addr = rdev->wb.gpu_addr;
    rdev->fw[0].data = rlc;
    rdev->rlc_fw = &rdev->fw[0];
    rdev->msi_enabled = true;
    rdev->ih.ring = ih;
    rdev->ih.gpu_addr = ih_gpu;
    r600_ih_ring_init(rdev, 65536);
    int result = r600_irq_init(rdev);
    if (result) return result;
    /* Upstream keeps this ring in snooped GTT; the bit is for non-cacheable VRAM. */
    WREG32(INTERRUPT_CNTL, RREG32(INTERRUPT_CNTL) | IH_REQ_NONSNOOP_EN);
    rdev->irq.installed = true;
    rdev->irq.ring_int[R600_RING_TYPE_DMA_INDEX].value = 1;
    rdev->irq.ring_int[RADEON_RING_TYPE_GFX_INDEX].value = 1;
    WREG32(SRBM_INT_CNTL, 0);
    result = evergreen_irq_set(rdev);
    if (result) return result;
    rdev->irq_wait = true;
    return 0;
}
void cedar_irq_stats(struct radeon_device *rdev, u32 *out) {
    out[0] = rdev->irqs.dma; out[1] = rdev->irqs.cp; out[2] = rdev->irqs.other; out[3] = rdev->irqs.missed;
}

/* Linux's CP bring-up: golden registers, evergreen_gpu_init, microcode, ring
 * test. Needs nothing from host memory; the ring lives in fixed VRAM. */
int cedar_cp_boot(struct radeon_device *rdev, const u8 *pfp, const u8 *me, volatile u32 *ring, u64 ring_gpu, u32 ring_bytes) {
    if (!ring || !pfp || !me || (ring_gpu & 4095) || ring_bytes < 65536 || (ring_bytes & (ring_bytes - 1)) || rdev->poisoned) return -EINVAL;
    rdev->fw[1].data = pfp;
    rdev->fw[2].data = me;
    rdev->pfp_fw = &rdev->fw[1];
    rdev->me_fw = &rdev->fw[2];
    rdev->ring[RADEON_RING_TYPE_GFX_INDEX] = (struct radeon_ring){ .rdev=rdev, .ring=ring, .gpu_addr=ring_gpu, .ring_size=ring_bytes,
        .ptr_mask=ring_bytes/4-1, .idx=RADEON_RING_TYPE_GFX_INDEX, .align_mask=15, .nop=CP_PACKET2 };
    gfx_init_once(rdev);
    int result = cedar_cp_start(rdev);
    if (result) rdev->ring[RADEON_RING_TYPE_GFX_INDEX].ready = false;
    return result;
}
/* One indirect buffer and its end-of-pipe fence. The caller keeps the buffer
 * and everything it reaches pinned until the returned sequence signals. */
int cedar_cp_submit(struct radeon_device *rdev, u64 ib_gpu, u32 length_dw, u32 *seq) {
    struct radeon_ring *ring = &rdev->ring[RADEON_RING_TYPE_GFX_INDEX];
    if (!ring->ready || rdev->poisoned) return -EIO;
    if ((ib_gpu & 3) || !length_dw || length_dw >= (1u << 20)) return -EINVAL;
    int result = radeon_ring_lock(rdev, ring, 64);
    if (result) return result;
    struct radeon_ib ib = { .ring = RADEON_RING_TYPE_GFX_INDEX, .gpu_addr = ib_gpu, .length_dw = length_dw };
    evergreen_ring_ib_execute(rdev, &ib);
    struct radeon_fence *fence;
    radeon_fence_emit(rdev, &fence, RADEON_RING_TYPE_GFX_INDEX);
    radeon_ring_unlock_commit(rdev, ring, false);
    *seq = (u32)fence->seq;
    return 0;
}
int cedar_cp_wait(struct radeon_device *rdev, u32 seq) {
    return wait_fence(rdev, RADEON_RING_TYPE_GFX_INDEX, seq);
}
/* Upstream's CP ring test goes through a scratch register; this exercises the
 * fetch path, the fence and its interrupt the same way a client's IB does. */
u32 cedar_cp_scratch(struct radeon_device *rdev) { return RREG32(0x8500); }
void cedar_cp_ib_test_write(volatile u32 *ib, u32 value) {
    ib[0] = PACKET3(PACKET3_SET_CONFIG_REG, 1);
    ib[1] = (0x8500 - PACKET3_SET_CONFIG_REG_START) >> 2;
    ib[2] = value;
}

/* A GTT of `pages` entries, all invalid until bound. The owner keeps bus
 * mastering off until this succeeds, as for cedar_map_host. */
int cedar_gart_start(struct radeon_device *rdev, volatile u64 *table, u64 table_gpu, u32 pages) {
    if (!table || ((uintptr_t)table & 7) || (table_gpu & 4095) || !pages || pages > (1u<<18) || rdev->gart.ptr ||
        !valid_copy_range(rdev, table_gpu, pages*8) || rdev->poisoned) return -EINVAL;
    int result = wait_idle(rdev, 0, false);
    if (result) return result;
    rdev->gart.ptr = (void *)table;
    rdev->gart.robj = (void *)table;
    rdev->gart.table_addr = table_gpu;
    rdev->gart.table_size = pages*8;
    rdev->mc.gtt_start = 0x10000000;
    rdev->mc.gtt_size = (u64)pages << 12;
    rdev->mc.gtt_end = rdev->mc.gtt_start + rdev->mc.gtt_size - 1;
    if (!rdev->dummy_page.addr) rdev->dummy_page.addr = rdev->wb.gpu_addr;
    for (u32 i = 0; i < pages; i++) rs600_gart_set_page(rdev, i, 0);
    flush(rdev);
    result = cedar_upstream_gart_enable(rdev);
    u32 response = (RREG32(VM_CONTEXT0_REQUEST_RESPONSE)&RESPONSE_TYPE_MASK)>>RESPONSE_TYPE_SHIFT;
    if (result || response != 1) {
        cedar_local_vm(rdev);
        rdev->gart.ready = false;
        rdev->poisoned = true;
        r600_dma_stop(rdev);
        return result ? result : -ETIMEDOUT;
    }
    return 0;
}
/* Bind pinned coherent RAM, or clear with bus 0, then flush the TLB. The caller
 * has waited for anything that could still reach an entry it clears. */
int cedar_gart_bind(struct radeon_device *rdev, u32 page, u64 bus, u32 pages) {
    u64 entries = rdev->mc.gtt_size >> 12;
    if (!rdev->gart.ready || !pages || page >= entries || pages > entries - page || (bus & 4095) || bus >= (1ull<<40)) return -EINVAL;
    for (u32 i = 0; i < pages; i++)
        rs600_gart_set_page(rdev, page + i, bus ? rs600_gart_get_page_entry(bus + (u64)i*4096,
            RADEON_GART_PAGE_VALID|RADEON_GART_PAGE_READ|RADEON_GART_PAGE_WRITE|RADEON_GART_PAGE_SNOOP) : 0);
    flush(rdev);
    evergreen_pcie_gart_tlb_flush(rdev);
    return 0;
}
u64 cedar_gtt_start(struct radeon_device *rdev) { return rdev->mc.gtt_start; }
int cedar_dma_submit(struct radeon_device *rdev, u64 src, u64 dst, u32 pages, u32 *seq) {
    if (!pages || pages > 256 || ((src|dst)&4095)) return -EINVAL;
    u32 bytes = pages << 12;
    if (!valid_copy_range(rdev,src,bytes) || !valid_copy_range(rdev,dst,bytes) || (src < dst+bytes && dst < src+bytes)) return -EINVAL;
    if (rdev->poisoned) return -EIO;
    flush(rdev);
    struct radeon_fence *fence = evergreen_copy_dma(rdev,src,dst,pages,NULL);
    if (IS_ERR(fence)) return PTR_ERR(fence);
    *seq = (u32)fence->seq;
    return 0;
}
void cedar_process_interrupts(struct radeon_device *rdev) { process_ih(rdev); }
/* The wait side, for an owner that sleeps outside this state. */
void cedar_poison(struct radeon_device *rdev) { timed_out(rdev); }
struct cedar_info { u32 tile_config, backend_map, max_backends, max_tile_pipes, max_pipes, num_ses, active_simds; };
void cedar_get_info(struct radeon_device *rdev, struct cedar_info *out) {
    out->tile_config = rdev->config.evergreen.tile_config;
    out->backend_map = rdev->config.evergreen.backend_map;
    out->max_backends = rdev->config.evergreen.max_backends;
    out->max_tile_pipes = rdev->config.evergreen.max_tile_pipes;
    out->max_pipes = rdev->config.evergreen.max_pipes;
    out->num_ses = rdev->config.evergreen.num_ses;
    out->active_simds = rdev->config.evergreen.active_simds;
}
int cedar_dma_submit_ib(struct radeon_device *rdev, u64 ib_gpu, u32 length_dw, u32 *seq) {
    struct radeon_ring *ring = &rdev->ring[R600_RING_TYPE_DMA_INDEX];
    if (rdev->poisoned) return -EIO;
    /* The DMA engine fetches IBs on 32-byte boundaries. */
    if ((ib_gpu & 31) || !length_dw || length_dw >= (1u << 20)) return -EINVAL;
    int result = radeon_ring_lock(rdev, ring, 40);
    if (result) return result;
    struct radeon_ib ib = { .ring = R600_RING_TYPE_DMA_INDEX, .gpu_addr = ib_gpu, .length_dw = length_dw };
    evergreen_dma_ring_ib_execute(rdev, &ib);
    struct radeon_fence *fence;
    radeon_fence_emit(rdev, &fence, R600_RING_TYPE_DMA_INDEX);
    radeon_ring_unlock_commit(rdev, ring, false);
    *seq = (u32)fence->seq;
    return 0;
}
