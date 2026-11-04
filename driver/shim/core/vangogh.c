/* SPDX-License-Identifier: MIT */
/* Native Van Gogh bring-up using Linux's unchanged GMC and hub blocks. */
#include "amdgpu.h"
#include "gpud_core.h"
#include "amdgpu_atombios.h"
#include "gmc_v10_0.h"
#include "hdp_v5_0.h"
#include "nbio_v7_2.h"
#include "sdma_v5_2.h"
#include "navi10_ih.h"
#include "gfx_v10_0.h"
#include "nvd.h"
#include "navi10_sdma_pkt_open.h"

extern const struct gpud_platform *lkpi_platform;
extern int gpud_mem_create(struct amdgpu_device *, const struct gpud_device_info *);
extern int gpud_mem_scratch_init(struct amdgpu_device *);
extern const char *lkpi_firmware_dir;
extern int gpud_ib_pool_init(struct amdgpu_device *);
extern void gpud_nv_init_doorbell_index(struct amdgpu_device *);
extern int gpud_vangogh_smu_probe(struct amdgpu_device *);
extern void gpud_vangogh_gfx_status(struct amdgpu_device *);

struct irq_context {
	struct amdgpu_device *adev;
	const struct gpud_test_irq *event;
	atomic_t stop;
	u64 notifications;
	int error;
};

static void *irq_worker(void *arg)
{
	struct irq_context *ctx = arg;
	while (!atomic_read(&ctx->stop)) {
		int r = ctx->event->wait(ctx->event->ctx, 50);
		if (r < 0) { ctx->error = r; break; }
		if (r > 0) {
			ctx->notifications += r;
			gpud_irq_process(ctx->adev);
		}
	}
	return NULL;
}

static u32 direct_read(struct amdgpu_device *adev, u32 reg, u32 flags, u32 hwip, u32 inst)
{
	BUG_ON(inst || (flags & ~(AMDGPU_REGS_NO_KIQ | AMDGPU_REGS_RLC)) ||
	       (u64)reg * 4 + 4 > adev->rmmio_size);
	return readl((u8 *)adev->rmmio + reg * 4);
}

static void direct_write(struct amdgpu_device *adev, u32 reg, u32 value, u32 flags, u32 hwip, u32 inst)
{
	BUG_ON(inst || (flags & ~(AMDGPU_REGS_NO_KIQ | AMDGPU_REGS_RLC)) ||
	       (u64)reg * 4 + 4 > adev->rmmio_size);
	writel(value, (u8 *)adev->rmmio + reg * 4);
}

static const struct amdgpu_rlc_reg_funcs direct_access = { direct_read, direct_write };

static int hwip(u32 id)
{
	switch (id) {
	case 11: return GC_HWIP;
	case 41: return HDP_HWIP;
	case 34: return MMHUB_HWIP;
	case 35: return ATHUB_HWIP;
	case 108: return NBIO_HWIP;
	case 271: return DCE_HWIP;
	case 150: return UMC_HWIP;
	case 42: return SDMA0_HWIP;
	case 40: return OSSSYS_HWIP;
	case 1: return MP1_HWIP;
	case 4: return SMUIO_HWIP;
	case 255: return MP0_HWIP;
	default: return -1;
	}
}

/* Exercise the client submission path at VAs above 512 GiB, with both host
 * and VRAM leaves, then replace a mapping to check TLB invalidation. */
static int client_vm_test(struct amdgpu_device *a)
{
	const u64 code_va = 0x8000000000, data_va = 0x9000000000;
	const u64 rwx = AMDGPU_PTE_VALID | AMDGPU_PTE_READABLE | AMDGPU_PTE_WRITEABLE | AMDGPU_PTE_EXECUTABLE;
	struct gpud_vm *vm = gpud_vm_create(a, 1);
	struct amdgpu_bo *host = NULL, *local = NULL;
	u32 *cpu = NULL, *vram = NULL;
	int r = -ENOMEM;
	if (!vm) return r;
	dev_info(a->dev, "VM: allocating client code and targets\n");
	r = amdgpu_bo_create_kernel(a, 4 * PAGE_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_GTT, &host, NULL, (void **)&cpu);
	if (r) goto done;
	r = amdgpu_bo_create_kernel(a, PAGE_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_VRAM, &local, NULL, (void **)&vram);
	if (r) goto done;
	r = gpud_vm_map(vm, code_va, host->size, host->iova, rwx | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED);
	if (r) goto done;
	r = gpud_vm_map(vm, data_va, PAGE_SIZE, local->vram_offset, rwx); if (r) goto done;
	u32 *dma = cpu, *gfx = cpu + PAGE_SIZE / 4, *compute = cpu + 2 * PAGE_SIZE / 4;
	u64 host_target = code_va + 3 * PAGE_SIZE;
	dma[0] = SDMA_PKT_HEADER_OP(SDMA_OP_WRITE) | SDMA_PKT_HEADER_SUB_OP(SDMA_SUBOP_WRITE_LINEAR);
	dma[1] = lower_32_bits(host_target); dma[2] = upper_32_bits(host_target);
	dma[3] = SDMA_PKT_WRITE_UNTILED_DW_3_COUNT(0); dma[4] = 0x53444d41;
	for (unsigned i = 5; i < 8; i++) dma[i] = SDMA_PKT_NOP_HEADER_OP(SDMA_OP_NOP);
	gfx[0] = compute[0] = PACKET3(PACKET3_WRITE_DATA, 3);
	gfx[1] = compute[1] = WRITE_DATA_DST_SEL(5) | WR_CONFIRM;
	gfx[2] = lower_32_bits(data_va); gfx[3] = upper_32_bits(data_va); gfx[4] = 0x47584631;
	compute[2] = lower_32_bits(host_target + 4); compute[3] = upper_32_bits(host_target + 4); compute[4] = 0x434f4d50;
	u32 types[] = { AMDGPU_HW_IP_DMA, AMDGPU_HW_IP_GFX, AMDGPU_HW_IP_COMPUTE };
	for (unsigned i = 0; i < ARRAY_SIZE(types); i++) {
		int ring = gpud_ring_for(a, types[i], 0);
		struct gpud_ib ib = { .va = code_va + i * PAGE_SIZE, .size_dw = i ? 5 : 8,
			.flags = AMDGPU_IB_FLAG_EMIT_MEM_SYNC };
		u64 seq;
		dev_info(a->dev, "VM: submitting client IB on type %u\n", types[i]);
		r = gpud_submit(a, ring, vm, &ib, 1, &seq); if (r) goto done;
		r = gpud_fence_wait(a, ring, seq, 500 * NSEC_PER_MSEC);
		if (r) { dev_err(a->dev, "VM: client fence timed out on type %u\n", types[i]); abort(); }
		amdgpu_device_invalidate_hdp(a, NULL);
		u32 actual = i == 1 ? readl(vram) : READ_ONCE(cpu[3 * PAGE_SIZE / 4 + (i == 2)]);
		u32 expected = i == 0 ? dma[4] : i == 1 ? gfx[4] : compute[4];
		if (actual != expected) { r = -EIO; goto done; }
	}
	r = gpud_vm_map(vm, data_va, PAGE_SIZE, host->iova + 3 * PAGE_SIZE,
		rwx | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED); if (r) goto done;
	gfx[4] = 0x52454d41;
	struct gpud_ib ib = { .va = code_va + PAGE_SIZE, .size_dw = 5, .flags = AMDGPU_IB_FLAG_EMIT_MEM_SYNC };
	u64 seq; int ring = gpud_ring_for(a, AMDGPU_HW_IP_GFX, 0);
	r = gpud_submit(a, ring, vm, &ib, 1, &seq); if (r) goto done;
	if (gpud_fence_wait(a, ring, seq, 500 * NSEC_PER_MSEC)) abort();
	amdgpu_device_invalidate_hdp(a, NULL);
	if (READ_ONCE(cpu[3 * PAGE_SIZE / 4]) != gfx[4] || readl(vram) != 0x47584631) { r = -EIO; goto done; }
	r = gpud_vm_unmap(vm, data_va, PAGE_SIZE); if (r) goto done;
	dev_info(a->dev, "VM: four-level host/VRAM writes and remap passed\n");
done:
	/* Every submitted job completed before its tables or BOs are retired. */
	gpud_vm_destroy(vm);
	gpud_bo_retire_kernel(a, &host); gpud_bo_retire_kernel(a, &local);
	return r;
}

int gpud_vangogh_memory_test(const struct gpud_platform *platform, const struct gpud_device_info *info,
	const struct gpud_ip *ips, size_t count, const u32 geometry[22], const struct gpud_test_irq *event, int graphics)
{
	struct amdgpu_device *adev = NULL;
	struct pci_dev pdev = {0};
	struct pci_bus bus = {0};
	struct amdgpu_ip_block block = { .version = &gmc_v10_0_ip_block };
	struct amdgpu_bo *host = NULL;
	const struct amd_ip_funcs *f = block.version->funcs;
	int r = -EINVAL;
	bool sw = false, hw = false;
	bool sdma_early = false, sdma_sw = false, sdma_hw = false, wb = false;
	struct amdgpu_ip_block *dma_block = NULL;
	struct amdgpu_ip_block *ih_block = NULL;
	bool ih_sw = false, ih_hw = false, worker = false, vm_irq = false, sdma_irq = false;
	struct amdgpu_ip_block *gfx_block = NULL;
	bool gfx_sw = false, gfx_hw = false, doorbell = false;
	bool ring_irq[AMDGPU_MAX_RINGS] = {0};
	bool psp = false;
	pthread_t thread;
	struct irq_context irq = { .event = event };
	bool sdma_test = event != NULL;
	if ((event && !event->wait) || !platform || !info || !ips || !geometry || count > 64 || info->vendor != 0x1002 || info->device != 0x163f ||
	    !info->mmio || ((uintptr_t)info->mmio & 3) || info->mmio_size != 0x80000 ||
	    !info->vram || info->vram_size < (64 << 20) || !info->bios || !info->bios_size ||
	    geometry[0] != 1 || geometry[16] != 1 || geometry[1] != 4 || geometry[2] != 0)
		return -EINVAL;
	if (graphics && (!event || !info->doorbell || info->doorbell_size != (2 << 20) ||
	    !info->doorbell_bar_addr || ((uintptr_t)info->doorbell & 7))) return -EINVAL;
	adev = calloc(1, sizeof(*adev));
	if (!adev) return -ENOMEM;
	for (size_t i = 0; i < count; i++) {
		int ip = hwip(ips[i].hw_id);
		if (ip < 0) continue;
		unsigned expected = ip == GC_HWIP || ip == SDMA0_HWIP || ip == MMHUB_HWIP || ip == ATHUB_HWIP ? 3 :
			ip == NBIO_HWIP ? 6 : ip == DCE_HWIP || ip == MP1_HWIP || ip == MP0_HWIP ? 5 :
			ip == SMUIO_HWIP && ips[i].instance == 0 ? 4 : 2;
		if (ips[i].instance >= HWIP_MAX_INSTANCE || ips[i].count == 0 || ips[i].count > 16 ||
		    ips[i].count != expected || adev->reg_offset[ip][ips[i].instance]) goto out;
		adev->reg_offset[ip][ips[i].instance] = (u32 *)ips[i].bases;
		adev->ip_versions[ip][ips[i].instance] = ips[i].version;
	}
	if (amdgpu_ip_version(adev, GC_HWIP, 0) != IP_VERSION(10, 3, 1) ||
	    amdgpu_ip_version(adev, MMHUB_HWIP, 0) != IP_VERSION(2, 3, 0) ||
	    amdgpu_ip_version(adev, HDP_HWIP, 0) != IP_VERSION(5, 0, 4) ||
	    amdgpu_ip_version(adev, NBIO_HWIP, 0) != IP_VERSION(7, 2, 0) ||
	    amdgpu_ip_version(adev, UMC_HWIP, 0) != IP_VERSION(10, 0, 0)) goto out;
	if (sdma_test && (amdgpu_ip_version(adev, SDMA0_HWIP, 0) != IP_VERSION(5, 2, 1) ||
	    amdgpu_ip_version(adev, OSSSYS_HWIP, 0) != IP_VERSION(5, 2, 0) || !info->firmware_dir)) goto out;
	if (graphics && (amdgpu_ip_version(adev, MP0_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    amdgpu_ip_version(adev, MP1_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    amdgpu_ip_version(adev, SMUIO_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    adev->reg_offset[MP0_HWIP][0][0] > 0x1f000 ||
	    adev->reg_offset[MP1_HWIP][0][0] > 0x1f000 ||
	    adev->reg_offset[SMUIO_HWIP][0][0] > 0x1f000)) goto out;
	/* Bound each required direct segment before an upstream register macro can
	 * add its 32-bit offset. Unused SMN segments can legitimately be larger. */
	if (adev->reg_offset[GC_HWIP][0][0] > 0x18000 ||
	    adev->reg_offset[MMHUB_HWIP][0][1] > 0x1d000 ||
	    adev->reg_offset[HDP_HWIP][0][0] > 0x1f000 ||
	    adev->reg_offset[NBIO_HWIP][0][2] > 0x1f000) goto out;
	lkpi_platform = platform;
	if (info->firmware_dir) lkpi_firmware_dir = info->firmware_dir;
	bus.number = info->bus;
	pdev.bus = &bus; pdev.devfn = info->devfn; pdev.platform = platform;
	pdev.vendor = info->vendor; pdev.device = info->device;
	pdev.dev.name = "gpud-vangogh";
	pdev.bar_start[0] = info->vram_bar_addr; pdev.bar_len[0] = info->vram_size;
	adev->pdev = &pdev; adev->dev = &pdev.dev; adev->ddev.dev = &pdev.dev;
	adev->asic_type = CHIP_VANGOGH; adev->family = AMDGPU_FAMILY_VGH; adev->flags = AMD_IS_APU;
	adev->rmmio = info->mmio; adev->rmmio_size = info->mmio_size;
	adev->usec_timeout = AMDGPU_MAX_USEC_TIMEOUT;
	adev->bios = (u8 *)info->bios; adev->bios_size = info->bios_size; adev->is_atom_fw = true;
	adev->gfx.rlc.reg_funcs = &direct_access;
	adev->gfx.config.max_shader_engines = geometry[0];
	adev->gfx.config.max_sh_per_se = geometry[16];
	adev->gfx.config.max_cu_per_sh = 2 * (geometry[1] + geometry[2]);
	adev->gfx.config.max_backends_per_se = geometry[3];
	adev->gfx.config.max_texture_channel_caches = geometry[4];
	adev->gfx.config.max_gprs = geometry[5];
	adev->gfx.config.max_gs_threads = geometry[6];
	adev->gfx.config.gs_vgt_table_depth = geometry[7];
	adev->gfx.config.gs_prim_buffer_depth = geometry[8];
	adev->gfx.config.double_offchip_lds_buf = geometry[10];
	adev->gfx.cu_info.wave_front_size = geometry[11];
	adev->gfx.cu_info.max_waves_per_simd = geometry[12];
	adev->gfx.cu_info.max_scratch_slots_per_cu = geometry[13];
	adev->gfx.cu_info.lds_size = geometry[14];
	adev->gfx.config.num_sc_per_sh = geometry[15] / geometry[16];
	adev->gfx.config.num_packer_per_sc = geometry[17];
	adev->gfx.cu_info.simd_per_cu = 2;
	adev->gfx.xcc_mask = 1;
	adev->vm_manager.id_mgr[AMDGPU_GFXHUB(0)].num_ids = 16;
	adev->vm_manager.id_mgr[AMDGPU_MMHUB0(0)].num_ids = 16;
	mutex_init(&adev->srbm_mutex);
	mutex_init(&adev->grbm_idx_mutex);
	if (graphics) {
		adev->doorbell.cpu_addr = info->doorbell;
		adev->doorbell.size = info->doorbell_size;
		adev->doorbell.base = info->doorbell_bar_addr;
		gpud_nv_init_doorbell_index(adev);
		/* Match the disabled DPM/GFXOFF policy in both upstream call sites. */
		amdgpu_pp_feature_mask = 0;
	}
	adev->nbio.funcs = &nbio_v7_2_funcs; adev->hdp.funcs = &hdp_v5_0_funcs;
	spin_lock_init(&adev->reg.pcie.lock);
	spin_lock_init(&adev->wb.lock);
	spin_lock_init(&adev->irq.lock);
	adev->reg.pcie.port_rreg = amdgpu_device_pcie_port_rreg;
	adev->reg.pcie.port_wreg = amdgpu_device_pcie_port_wreg;
	block.adev = adev;
	r = f->early_init(&block); if (r) goto out;
	r = amdgpu_atombios_init(adev); if (r) goto out;
	r = gpud_mem_create(adev, info); if (r) goto atom_out;
	dev_info(adev->dev, "GMC: early init; GC %u SE x %u SH x %u CU\n", geometry[0], geometry[16], adev->gfx.config.max_cu_per_sh);
	r = f->sw_init(&block); if (r) goto atom_out;
	sw = true;
	if (adev->gmc.vram_width != 128 || adev->gmc.vram_type != AMDGPU_VRAM_TYPE_LPDDR5 ||
	    adev->gmc.real_vram_size != (1ULL << 30)) { r = -EINVAL; goto finish; }
	r = gpud_mem_scratch_init(adev); if (r) goto finish;
	adev->nbio.funcs->set_reg_remap(adev);
	adev->nbio.funcs->remap_hdp_registers(adev);
	dev_info(adev->dev, "GMC: enabling hubs; GART physical %#llx\n", (unsigned long long)amdgpu_gmc_pd_addr(adev->gart.bo));
	hw = true; /* also quiesce a partially completed hardware init on failure */
	r = f->hw_init(&block); if (r) goto finish;
	for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++) {
		if (!test_bit(h, adev->vmhubs_mask)) continue;
		struct amdgpu_vmhub *hub = &adev->vmhub[h];
		u64 actual = RREG32(hub->ctx0_ptb_addr_lo32) | ((u64)RREG32(hub->ctx0_ptb_addr_hi32) << 32);
		if (actual != amdgpu_gmc_pd_addr(adev->gart.bo) || !(RREG32(hub->vm_context0_cntl) & 1)) { r = -EIO; goto finish; }
		dev_info(adev->dev, "GMC: hub %u page-table address and enable read back\n", h);
	}
	r = amdgpu_bo_create_kernel(adev, PAGE_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_GTT, &host, NULL, NULL);
	if (r) goto finish;
	u64 pte = readq((u8 *)adev->gart.ptr + ((host->gpu_addr - adev->gmc.gart_start) >> 12) * 8);
	if ((pte & adev->gmc.pte_addr_mask) != host->iova || (pte & 0x67) != 0x67 ||
	    (pte & adev->gart.gart_pte_flags) != adev->gart.gart_pte_flags) { r = -EIO; goto finish; }
	for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++) {
		if (!test_bit(h, adev->vmhubs_mask)) continue;
		struct amdgpu_vmhub *hub = &adev->vmhub[h];
		if (!(RREG32(hub->vm_inv_eng0_ack + 17 * hub->eng_distance) & 1)) { r = -ETIMEDOUT; goto finish; }
	}
	dev_info(adev->dev, "GMC: host IOVA %#llx mapped; both hub invalidations completed\n", (unsigned long long)host->iova);
	if (sdma_test) {
		adev->sdma.num_instances = 1;
		adev->firmware.load_type = graphics ? AMDGPU_FW_LOAD_PSP : AMDGPU_FW_LOAD_DIRECT;
		adev->debug_disable_gpu_ring_reset = true;
		adev->nbio.hdp_flush_reg = &nbio_v7_2_hdp_flush_reg;
		amdgpu_device_ip_block_add(adev, &navi10_ih_ip_block);
		amdgpu_device_ip_block_add(adev, &sdma_v5_2_ip_block);
		if (graphics) {
			amdgpu_device_ip_block_add(adev, &gfx_v10_0_ip_block);
			gfx_block = amdgpu_device_ip_get_ip_block(adev, AMD_IP_BLOCK_TYPE_GFX);
			dev_info(adev->dev, "GFX: early init and firmware\n");
			r = gfx_block->version->funcs->early_init(gfx_block); if (r) goto finish;
		}
		ih_block = amdgpu_device_ip_get_ip_block(adev, AMD_IP_BLOCK_TYPE_IH);
		dma_block = amdgpu_device_ip_get_ip_block(adev, AMD_IP_BLOCK_TYPE_SDMA);
		r = ih_block->version->funcs->early_init(ih_block); if (r) goto finish;
		r = dma_block->version->funcs->early_init(dma_block); if (r) goto finish;
		sdma_early = true;
		r = amdgpu_wb_init(adev); if (r) goto finish;
		wb = true;
		r = ih_block->version->funcs->sw_init(ih_block); if (r) goto finish;
		ih_sw = true;
		adev->irq.ih.use_doorbell = false;
		r = dma_block->version->funcs->sw_init(dma_block); if (r) goto finish;
		sdma_sw = true;
		/* The first acceptance uses upstream's register WPTR path, without
		 * granting or advertising a doorbell aperture to clients. */
		adev->sdma.instance[0].ring.use_doorbell = false;
		if (graphics) {
			dev_info(adev->dev, "GFX: software init\n");
			r = gfx_block->version->funcs->sw_init(gfx_block); if (r) goto finish;
			gfx_sw = true;
			dev_info(adev->dev, "PSP: firmware handoff\n");
			r = gpud_psp_start(adev);
			if (r) { dev_err(adev->dev, "PSP: handoff failed %d\n", r); abort(); }
			psp = true;
			adev->nbio.funcs->enable_doorbell_aperture(adev, true);
			adev->nbio.funcs->enable_doorbell_selfring_aperture(adev, true);
			doorbell = true;
		}
		r = f->late_init(&block); if (r) goto finish;
		vm_irq = true;
		ih_hw = true;
		r = ih_block->version->funcs->hw_init(ih_block); if (r) goto finish;
		r = amdgpu_irq_get(adev, &adev->sdma.trap_irq, 0); if (r) goto finish;
		sdma_irq = true;
		if (graphics) for (unsigned i = 0; i < adev->num_rings; i++) {
			struct amdgpu_ring *ring = adev->rings[i];
			if (ring->funcs->type == AMDGPU_RING_TYPE_SDMA) continue;
			r = amdgpu_irq_get(adev, ring->fence_drv.irq_src, ring->fence_drv.irq_type); if (r) goto finish;
			ring_irq[i] = true;
		}
		irq.adev = adev; atomic_set(&irq.stop, 0);
		if (pthread_create(&thread, NULL, irq_worker, &irq)) { r = -EIO; goto finish; }
		worker = true;
		sdma_hw = true;
		r = dma_block->version->funcs->hw_init(dma_block); if (r) goto finish;
		dev_info(adev->dev, "SDMA: GPU ring write to host memory passed\n");
		r = gpud_ib_pool_init(adev); if (r) goto finish;
		r = amdgpu_ring_test_ib(&adev->sdma.instance[0].ring, HZ); if (r) goto finish;
		dev_info(adev->dev, "SDMA: indirect-buffer write and fence passed\n");
		if (graphics) {
			dev_info(adev->dev, "GFX: hardware init\n");
			gpud_vangogh_gfx_status(adev);
			r = gpud_vangogh_smu_probe(adev); if (r) goto finish;
			r = gfx_block->version->funcs->hw_init(gfx_block);
			if (r) { gpud_vangogh_gfx_status(adev); dev_err(adev->dev, "GFX: hardware init failed %d\n", r); abort(); }
			gfx_hw = true;
			r = gpud_device_ib_tests(adev, HZ); if (r) goto finish;
			dev_info(adev->dev, "GFX: all graphics and compute IB tests passed\n");
			r = client_vm_test(adev); if (r) goto finish;
		}
	}
finish:
	if (gfx_hw) {
		gfx_block->version->funcs->hw_fini(gfx_block);
		dev_info(adev->dev, "GFX: queues stopped\n");
	}
	if (sdma_hw) {
		dma_block->version->funcs->hw_fini(dma_block);
		/* Linux's wait_for_idle helper reads four engines unconditionally.
		 * Van Gogh has one: use the instance-aware is_idle method instead. */
		u64 deadline = lkpi_ktime_ns() + 100000000;
		while (!dma_block->version->funcs->is_idle(dma_block)) {
			if (lkpi_ktime_ns() >= deadline) abort();
			udelay(10);
		}
	}
	if (psp) gpud_psp_stop(adev);
	if (worker) {
		atomic_set(&irq.stop, 1);
		pthread_join(thread, NULL);
		if (!r && (irq.error || !irq.notifications)) r = -EIO;
		dev_info(adev->dev, "IH: %llu MSI notifications, status %d\n", (unsigned long long)irq.notifications, irq.error);
	}
	if (sdma_irq) amdgpu_irq_put(adev, &adev->sdma.trap_irq, 0);
	for (unsigned i = 0; i < adev->num_rings; i++)
		if (ring_irq[i]) amdgpu_irq_put(adev, adev->rings[i]->fence_drv.irq_src, adev->rings[i]->fence_drv.irq_type);
	if (vm_irq) amdgpu_irq_put(adev, &adev->gmc.vm_fault, 0);
	if (ih_hw) ih_block->version->funcs->hw_fini(ih_block);
	/* The hardware is disabled and the IRQ worker joined before any backing
	 * is released. The native test does not leave a live ring behind. */
	if (sdma_sw) dma_block->version->funcs->sw_fini(dma_block);
	else if (sdma_early) amdgpu_sdma_destroy_inst_ctx(adev, true);
	if (gfx_sw) gfx_block->version->funcs->sw_fini(gfx_block);
	if (doorbell) {
		adev->nbio.funcs->enable_doorbell_selfring_aperture(adev, false);
		adev->nbio.funcs->enable_doorbell_aperture(adev, false);
	}
	if (ih_sw) {
		amdgpu_ih_ring_fini(adev, &adev->irq.ih);
		amdgpu_ih_ring_fini(adev, &adev->irq.ih_soft);
		ih_block->version->funcs->sw_fini(ih_block);
	}
	if (wb) amdgpu_wb_fini(adev);
	if (hw) {
		f->hw_fini(&block);
		for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++)
			if (test_bit(h, adev->vmhubs_mask) && (RREG32(adev->vmhub[h].vm_context0_cntl) & 1)) abort();
	}
	amdgpu_bo_free_kernel(&host, NULL, NULL);
	amdgpu_bo_free_kernel(&adev->mem_scratch.robj, NULL, NULL);
	if (sw) f->sw_fini(&block);
	dev_info(adev->dev, "GMC: test result %d; contexts disabled\n", r);
atom_out:
	amdgpu_atombios_fini(adev);
out:
	if (adev) free(adev->mman.gtt_mgr_priv);
	free(adev);
	return r;
}
