/* SPDX-License-Identifier: MIT */
/* Native Van Gogh bring-up using Linux's unchanged GMC and hub blocks. */
#include "amdgpu.h"
#include "gpud_core.h"
#include "vangogh_irq.h"
#include <unistd.h>
#include "ivsrcid/gfx/irqsrcs_gfx_10_1.h"
#include "ivsrcid/vmc/irqsrcs_vmc_1_0.h"
#include "ivsrcid/sdma0/irqsrcs_sdma0_5_0.h"
#include "amdgpu_atombios.h"
#include "amdgpu_atomfirmware.h"
#include "gmc_v10_0.h"
#include "hdp_v5_0.h"
#include "nbio_v7_2.h"
#include "sdma_v5_2.h"
#include "navi10_ih.h"
#include "gfx_v10_0.h"
#include "nvd.h"
#include "navi10_sdma_pkt_open.h"
#include "vangogh_pm.h"
#include "soc15_common.h"
#include "gc/gc_10_1_0_offset.h"
#include "gc/gc_10_1_0_sh_mask.h"

extern const struct gpud_platform *lkpi_platform;
extern int gpud_mem_create(struct amdgpu_device *, const struct gpud_device_info *);
extern int gpud_mem_scratch_init(struct amdgpu_device *);
extern const char *lkpi_firmware_dir;
extern int gpud_ib_pool_init(struct amdgpu_device *);
extern void gpud_nv_init_doorbell_index(struct amdgpu_device *);
extern void gpud_vangogh_gfx_status(struct amdgpu_device *);

/* The protocol memory and thread stay alive across every retained transition.
 * PARKED is CPU callback exclusion, not an IH/DMA drain acknowledgement. */
struct irq_context {
 struct amdgpu_device *adev;
 const struct gpud_test_irq *event;
 atomic_t stop, exited, serviced, error;
 atomic64_t request, parked, permit, running;
 u64 notifications; /* worker-owned; read only after final join */
};

static void irq_fault(struct irq_context *ctx, int error)
{
 if (error < 0) atomic_cmpxchg(&ctx->error, 0, error);
}

static void irq_context_init(struct irq_context *ctx, struct amdgpu_device *adev)
{
 ctx->adev = adev;
 atomic_set(&ctx->stop, 0); atomic_set(&ctx->exited, 0);
 atomic_set(&ctx->serviced, 0); atomic_set(&ctx->error, 0);
 atomic64_set(&ctx->request, 0); atomic64_set(&ctx->parked, 0);
 atomic64_set(&ctx->permit, 0); atomic64_set(&ctx->running, 0);
 ctx->notifications = 0;
}

/* This loop touches only private protocol memory. In particular it never
 * consumes the device notification or accesses adev/IH/ring backing. */
static bool irq_parked_wait(struct irq_context *ctx, u64 epoch)
{
 u64 previous = (u64)atomic64_read(&ctx->running);
 if (!epoch || previous == U64_MAX || epoch != previous + 1 ||
     (u64)atomic64_read(&ctx->permit) != previous) {
  irq_fault(ctx, -EPROTO);
  return false;
 }
 /* Seq-cst shim atomics provide the release/acquire publication required by
  * this protocol. All callbacks, logging and callback locks are behind us. */
 atomic64_set(&ctx->parked, epoch);
 while (!atomic_read(&ctx->stop)) {
  u64 request = (u64)atomic64_read(&ctx->request);
  u64 permit = (u64)atomic64_read(&ctx->permit);
  if (request != epoch || (permit != previous && permit != epoch))
   irq_fault(ctx, -EPROTO);
  if (!atomic_read(&ctx->error) && permit == epoch) {
   atomic64_set(&ctx->running, epoch);
   return true;
  }
  lkpi_msleep(1);
 }
 return false;
}

static void *irq_worker(void *arg)
{
 struct irq_context *ctx = arg;
 while (!atomic_read(&ctx->stop)) {
  u64 request = (u64)atomic64_read(&ctx->request);
  if (request != (u64)atomic64_read(&ctx->running)) {
   if (!irq_parked_wait(ctx, request)) break;
   continue;
  }
  if (atomic_read(&ctx->error)) { lkpi_msleep(1); continue; }
  int r = ctx->event->wait(ctx->event->ctx, 50);
  if (r < 0) irq_fault(ctx, r);
  if (atomic_read(&ctx->stop)) break;
  /* A wake racing the request must not enter another GPU callback. */
  if ((u64)atomic64_read(&ctx->request) != (u64)atomic64_read(&ctx->running) ||
      atomic_read(&ctx->error)) continue;
  if (r > 0) {
   ctx->notifications += r;
   gpud_irq_process(ctx->adev); /* imported loop is deliberately unchanged */
   atomic_inc(&ctx->serviced);
  }
 }
 atomic_set(&ctx->exited, 1);
 return NULL;
}

/* Finite owner observations cannot cancel a blocked callback/MMIO or make a
 * real-time scheduling guarantee. Failure leaves the worker/backing retained. */
static int irq_park(struct irq_context *ctx)
{
 int r = atomic_read(&ctx->error);
 u64 epoch = (u64)atomic64_read(&ctx->request);
 if (r) return r;
 if (atomic_read(&ctx->stop) || atomic_read(&ctx->exited) || epoch == U64_MAX ||
     (u64)atomic64_read(&ctx->running) != epoch ||
     (u64)atomic64_read(&ctx->permit) != epoch ||
     (u64)atomic64_read(&ctx->parked) != epoch) {
  irq_fault(ctx, -EPROTO); return atomic_read(&ctx->error);
 }
 ++epoch;
 atomic64_set(&ctx->request, epoch);
 u64 deadline = lkpi_ktime_ns() + 100 * NSEC_PER_MSEC;
 while ((u64)atomic64_read(&ctx->parked) != epoch) {
  if ((r = atomic_read(&ctx->error))) return r;
  if (atomic_read(&ctx->exited)) return -EIO;
  if (lkpi_ktime_ns() >= deadline) return -ETIMEDOUT;
  udelay(10);
 }
 return atomic_read(&ctx->error);
}

static int irq_parked_status(struct irq_context *ctx)
{
 int r = atomic_read(&ctx->error);
 u64 epoch = (u64)atomic64_read(&ctx->request);
 if (r) return r;
 if (!epoch || atomic_read(&ctx->stop) || atomic_read(&ctx->exited) ||
     (u64)atomic64_read(&ctx->parked) != epoch ||
     (u64)atomic64_read(&ctx->running) != epoch - 1 ||
     (u64)atomic64_read(&ctx->permit) != epoch - 1) {
  irq_fault(ctx, -EPROTO); return atomic_read(&ctx->error);
 }
 return 0;
}

static int irq_resume_worker(struct irq_context *ctx)
{
 int r = irq_parked_status(ctx);
 u64 epoch = (u64)atomic64_read(&ctx->request);
 if (r) return r;
 atomic64_set(&ctx->permit, epoch);
 u64 deadline = lkpi_ktime_ns() + 100 * NSEC_PER_MSEC;
 while ((u64)atomic64_read(&ctx->running) != epoch) {
  if ((r = atomic_read(&ctx->error))) return r;
  if (atomic_read(&ctx->exited)) return -EIO;
  if (lkpi_ktime_ns() >= deadline) return -ETIMEDOUT;
  udelay(10);
 }
 return atomic_read(&ctx->error);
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

/* Exercise the client submission path with both host and VRAM leaves, then
 * replace a mapping to check TLB invalidation. The tables take addresses as
 * Client::va gives them; packets and IBs have them as the client wrote them. */
static int client_vm_test(struct amdgpu_device *a, const u64 code_va, const u64 data_va)
{
	const u64 code_table = code_va & AMDGPU_GMC_HOLE_MASK, data_table = data_va & AMDGPU_GMC_HOLE_MASK;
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
	r = gpud_vm_map(vm, code_table, host->size, host->iova, rwx | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED);
	if (r) goto done;
	r = gpud_vm_map(vm, data_table, PAGE_SIZE, local->vram_offset, rwx); if (r) goto done;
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
	r = gpud_vm_map(vm, data_table, PAGE_SIZE, host->iova + 3 * PAGE_SIZE,
		rwx | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED); if (r) goto done;
	gfx[4] = 0x52454d41;
	struct gpud_ib ib = { .va = code_va + PAGE_SIZE, .size_dw = 5, .flags = AMDGPU_IB_FLAG_EMIT_MEM_SYNC };
	u64 seq; int ring = gpud_ring_for(a, AMDGPU_HW_IP_GFX, 0);
	r = gpud_submit(a, ring, vm, &ib, 1, &seq); if (r) goto done;
	if (gpud_fence_wait(a, ring, seq, 500 * NSEC_PER_MSEC)) abort();
	amdgpu_device_invalidate_hdp(a, NULL);
	if (READ_ONCE(cpu[3 * PAGE_SIZE / 4]) != gfx[4] || readl(vram) != 0x47584631) { r = -EIO; goto done; }
	r = gpud_vm_unmap(vm, data_table, PAGE_SIZE); if (r) goto done;
	dev_info(a->dev, "VM: four-level host/VRAM writes and remap passed at %#llx\n", (unsigned long long)code_va);
done:
	/* Every submitted job completed before its tables or BOs are retired. */
	gpud_vm_destroy(vm);
	gpud_bo_retire_kernel(a, &host); gpud_bo_retire_kernel(a, &local);
	return r;
}

struct vangogh_lifetime {
	struct amdgpu_device *adev;
	struct pci_dev pdev;
	struct pci_bus bus;
	struct amdgpu_ip_block block;
	struct amdgpu_bo *host;
	struct amdgpu_ip_block *dma_block, *ih_block, *gfx_block;
	bool atom_ready, sw, hw, sdma_early, sdma_sw, sdma_hw, wb;
	bool ih_sw, ih_hw, worker, vm_irq, sdma_irq, gfx_sw, gfx_hw, doorbell, psp, pm;
	bool psp_allocated;
	enum { VANGOGH_RUNNING, VANGOGH_TRANSITION, VANGOGH_SUSPENDED, VANGOGH_FAILED } power_state;
	bool ring_irq[AMDGPU_MAX_RINGS];
	pthread_t thread;
	struct irq_context irq;
};

/* This is a deliberately enumerated VG fault policy, not a claim that all
 * possible interrupt/error states are recognized. Preserve normal callbacks. */
static struct irq_context *vangogh_irq_context(struct amdgpu_device *adev)
{
 if (adev->asic_type != CHIP_VANGOGH || !adev->gpud) return NULL;
 struct vangogh_lifetime *s = adev->gpud;
 return s->irq.adev == adev && s->irq.event ? &s->irq : NULL;
}

bool gpud_vangogh_irq_before_dispatch(struct amdgpu_device *adev, const struct amdgpu_iv_entry *entry)
{
 struct irq_context *ctx = vangogh_irq_context(adev);
 if (!ctx) return true;
 if (entry->ih != &adev->irq.ih) { irq_fault(ctx, -EOPNOTSUPP); return false; }
 if (entry->client_id == SOC15_IH_CLIENTID_IH && entry->src_id == 0 &&
     (entry->ring_id == 1 || entry->ring_id == 2)) {
  /* Exact VG owns only ring0; do not let the vendor self callback enqueue
   * an unowned detached IH1/2 consumer, even on malformed/late input. */
  irq_fault(ctx, -EOPNOTSUPP); return false;
 }
 bool fault = (entry->client_id == SOC15_IH_CLIENTID_VMC && entry->src_id == VMC_1_0__SRCID__VM_FAULT) ||
  (entry->client_id == SOC15_IH_CLIENTID_UTCL2 && entry->src_id == UTCL2_1_0__SRCID__FAULT) ||
  (entry->client_id == SOC15_IH_CLIENTID_DF && entry->src_id == 0) ||
  (entry->client_id == SOC15_IH_CLIENTID_GRBM_CP &&
   (entry->src_id == GFX_10_1__SRCID__CP_BAD_OPCODE_ERROR ||
    entry->src_id == GFX_10_1__SRCID__CP_PRIV_REG_FAULT ||
    entry->src_id == GFX_10_1__SRCID__CP_PRIV_INSTR_FAULT));
 if (entry->client_id == SOC15_IH_CLIENTID_SDMA0) {
  switch (entry->src_id) {
  case SDMA0_5_0__SRCID__SDMA_ATOMIC_TIMEOUT:
  case SDMA0_5_0__SRCID__SDMA_ECC:
  case SDMA0_5_0__SRCID__SDMA_PAGE_FAULT:
  case SDMA0_5_0__SRCID__SDMA_PAGE_NULL:
  case SDMA0_5_0__SRCID__SDMA_XNACK:
  case SDMA0_5_0__SRCID__SDMA_SEM_INCOMPLETE_TIMEOUT:
  case SDMA0_5_0__SRCID__SDMA_SEM_WAIT_FAIL_TIMEOUT:
  case SDMA0_5_0__SRCID__SDMA_SRAM_ECC:
  case SDMA0_5_0__SRCID__SDMA_VM_HOLE:
  case SDMA0_5_0__SRCID__SDMA_DOORBELL_INVALID:
   fault = true; break;
  default: break;
  }
 }
 if (fault) irq_fault(ctx, -EIO);
 return true;
}

void gpud_vangogh_irq_after_dispatch(struct amdgpu_device *adev, int result)
{
 struct irq_context *ctx = vangogh_irq_context(adev);
 if (ctx && result < 0) irq_fault(ctx, result);
}

static int vangogh_finish(struct vangogh_lifetime *s, int r);

static int vangogh_start(const struct gpud_platform *platform, const struct gpud_device_info *info,
	const struct gpud_ip *ips, size_t count, const u32 geometry[22], const struct gpud_test_irq *event, int graphics,
	struct amdgpu_device **retained)
{
	struct amdgpu_device *adev = NULL;
	struct vangogh_lifetime *s;
	const struct amd_ip_funcs *f = gmc_v10_0_ip_block.funcs;
	int r = -EINVAL;
	bool sdma_test = event != NULL;
	if ((event && !event->wait) || !platform || !info || !ips || !geometry || count > 64 || info->vendor != 0x1002 || info->device != 0x163f ||
	    !info->mmio || ((uintptr_t)info->mmio & 3) || info->mmio_size != 0x80000 ||
	    !info->vram || info->vram_size < (64 << 20) || !info->bios || !info->bios_size ||
	    geometry[0] != 1 || geometry[16] != 1 || geometry[1] != 4 || geometry[2] != 0)
		return -EINVAL;
	if (graphics && (!event || !info->doorbell || info->doorbell_size != (2 << 20) ||
	    !info->doorbell_bar_addr || ((uintptr_t)info->doorbell & 7))) return -EINVAL;
	s = calloc(1, sizeof(*s));
	if (!s) return -ENOMEM;
	s->block.version = &gmc_v10_0_ip_block;
	s->irq.event = event;
	adev = calloc(1, sizeof(*adev));
	if (!adev) { free(s); return -ENOMEM; }
	s->adev = adev;
	adev->gpud = s;
	for (size_t i = 0; i < count; i++) {
		int ip = hwip(ips[i].hw_id);
		if (ip < 0) continue;
		unsigned expected = ip == GC_HWIP || ip == SDMA0_HWIP || ip == MMHUB_HWIP || ip == ATHUB_HWIP ? 3 :
			ip == NBIO_HWIP ? 6 : ip == DCE_HWIP || ip == MP1_HWIP || ip == MP0_HWIP ? 5 :
			ip == SMUIO_HWIP && ips[i].instance == 0 ? 4 : 2;
		if (ips[i].instance >= HWIP_MAX_INSTANCE || ips[i].count == 0 || ips[i].count > 16 ||
		    ips[i].count != expected || adev->reg_offset[ip][ips[i].instance]) goto finish;
		adev->reg_offset[ip][ips[i].instance] = (u32 *)ips[i].bases;
		adev->ip_versions[ip][ips[i].instance] = ips[i].version;
	}
	if (amdgpu_ip_version(adev, GC_HWIP, 0) != IP_VERSION(10, 3, 1) ||
	    amdgpu_ip_version(adev, MMHUB_HWIP, 0) != IP_VERSION(2, 3, 0) ||
	    amdgpu_ip_version(adev, HDP_HWIP, 0) != IP_VERSION(5, 0, 4) ||
	    amdgpu_ip_version(adev, NBIO_HWIP, 0) != IP_VERSION(7, 2, 0) ||
	    amdgpu_ip_version(adev, UMC_HWIP, 0) != IP_VERSION(10, 0, 0)) goto finish;
	if (sdma_test && (amdgpu_ip_version(adev, SDMA0_HWIP, 0) != IP_VERSION(5, 2, 1) ||
	    amdgpu_ip_version(adev, OSSSYS_HWIP, 0) != IP_VERSION(5, 2, 0) || !info->firmware_dir)) goto finish;
	if (graphics && (amdgpu_ip_version(adev, MP0_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    amdgpu_ip_version(adev, MP1_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    amdgpu_ip_version(adev, SMUIO_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    adev->reg_offset[MP0_HWIP][0][0] > 0x1f000 ||
	    adev->reg_offset[MP1_HWIP][0][0] > 0x1f000 ||
	    adev->reg_offset[SMUIO_HWIP][0][0] > 0x1f000)) goto finish;
	/* Bound each required direct segment before an upstream register macro can
	 * add its 32-bit offset. Unused SMN segments can legitimately be larger. */
	if (adev->reg_offset[GC_HWIP][0][0] > 0x18000 ||
	    adev->reg_offset[MMHUB_HWIP][0][1] > 0x1d000 ||
	    adev->reg_offset[HDP_HWIP][0][0] > 0x1f000 ||
	    adev->reg_offset[NBIO_HWIP][0][2] > 0x1f000) goto finish;
	lkpi_platform = platform;
	if (info->firmware_dir) lkpi_firmware_dir = info->firmware_dir;
	s->bus.number = info->bus;
	s->pdev.bus = &s->bus; s->pdev.devfn = info->devfn; s->pdev.platform = platform;
	s->pdev.vendor = info->vendor; s->pdev.device = info->device;
	s->pdev.subsystem_vendor = info->subsystem_vendor; s->pdev.subsystem_device = info->subsystem_device;
	s->pdev.revision = info->revision;
	s->pdev.dev.name = "gpud-vangogh";
	s->pdev.bar_start[0] = info->vram_bar_addr; s->pdev.bar_len[0] = info->vram_size;
	adev->pdev = &s->pdev; adev->dev = &s->pdev.dev; adev->ddev.dev = &s->pdev.dev;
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
	mutex_init(&adev->gfx.gpu_clock_mutex);
	mutex_init(&adev->pm.mutex);
	if (graphics) {
		adev->doorbell.cpu_addr = info->doorbell;
		adev->doorbell.size = info->doorbell_size;
		adev->doorbell.base = info->doorbell_bar_addr;
		gpud_nv_init_doorbell_index(adev);
		/* Keep upstream GFXOFF entry points disabled. Clock DPM is managed
		 * separately through the platform SMU after the queues are live. */
		amdgpu_pp_feature_mask = 0;
	}
	adev->nbio.funcs = &nbio_v7_2_funcs; adev->hdp.funcs = &hdp_v5_0_funcs;
	adev->rev_id = adev->nbio.funcs->get_rev_id(adev);
	adev->external_rev_id = adev->rev_id + 1; /* Linux nv.c, GC 10.3.1 Van Gogh */
	spin_lock_init(&adev->reg.pcie.lock);
	spin_lock_init(&adev->wb.lock);
	spin_lock_init(&adev->irq.lock);
	adev->reg.pcie.port_rreg = amdgpu_device_pcie_port_rreg;
	adev->reg.pcie.port_wreg = amdgpu_device_pcie_port_wreg;
	s->block.adev = adev;
	r = f->early_init(&s->block); if (r) goto finish;
	r = amdgpu_atombios_init(adev); if (r) goto finish;
	s->atom_ready = true;
	r = gpud_mem_create(adev, info); if (r) goto finish;
	dev_info(adev->dev, "GMC: early init; GC %u SE x %u SH x %u CU\n", geometry[0], geometry[16], adev->gfx.config.max_cu_per_sh);
	r = f->sw_init(&s->block); if (r) goto finish;
	s->sw = true;
	if (adev->gmc.vram_width != 128 || adev->gmc.vram_type != AMDGPU_VRAM_TYPE_LPDDR5 ||
	    adev->gmc.real_vram_size != (1ULL << 30)) { r = -EINVAL; goto finish; }
	r = gpud_mem_scratch_init(adev); if (r) goto finish;
	adev->nbio.funcs->set_reg_remap(adev);
	adev->nbio.funcs->remap_hdp_registers(adev);
	dev_info(adev->dev, "GMC: enabling hubs; GART physical %#llx\n", (unsigned long long)amdgpu_gmc_pd_addr(adev->gart.bo));
	s->hw = true; /* also quiesce a partially completed hardware init on failure */
	r = f->hw_init(&s->block); if (r) goto finish;
	for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++) {
		if (!test_bit(h, adev->vmhubs_mask)) continue;
		struct amdgpu_vmhub *hub = &adev->vmhub[h];
		u64 actual = RREG32(hub->ctx0_ptb_addr_lo32) | ((u64)RREG32(hub->ctx0_ptb_addr_hi32) << 32);
		if (actual != amdgpu_gmc_pd_addr(adev->gart.bo) || !(RREG32(hub->vm_context0_cntl) & 1)) { r = -EIO; goto finish; }
		dev_info(adev->dev, "GMC: hub %u page-table address and enable read back\n", h);
	}
	r = amdgpu_bo_create_kernel(adev, PAGE_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_GTT, &s->host, NULL, NULL);
	if (r) goto finish;
	u64 pte = readq((u8 *)adev->gart.ptr + ((s->host->gpu_addr - adev->gmc.gart_start) >> 12) * 8);
	if ((pte & adev->gmc.pte_addr_mask) != s->host->iova || (pte & 0x67) != 0x67 ||
	    (pte & adev->gart.gart_pte_flags) != adev->gart.gart_pte_flags) { r = -EIO; goto finish; }
	for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++) {
		if (!test_bit(h, adev->vmhubs_mask)) continue;
		struct amdgpu_vmhub *hub = &adev->vmhub[h];
		if (!(RREG32(hub->vm_inv_eng0_ack + 17 * hub->eng_distance) & 1)) { r = -ETIMEDOUT; goto finish; }
	}
	dev_info(adev->dev, "GMC: host IOVA %#llx mapped; both hub invalidations completed\n", (unsigned long long)s->host->iova);
	if (sdma_test) {
		adev->sdma.num_instances = 1;
		adev->firmware.load_type = graphics ? AMDGPU_FW_LOAD_PSP : AMDGPU_FW_LOAD_DIRECT;
		adev->debug_disable_gpu_ring_reset = true;
		adev->nbio.hdp_flush_reg = &nbio_v7_2_hdp_flush_reg;
		amdgpu_device_ip_block_add(adev, &navi10_ih_ip_block);
		amdgpu_device_ip_block_add(adev, &sdma_v5_2_ip_block);
		if (graphics) {
			amdgpu_device_ip_block_add(adev, &gfx_v10_0_ip_block);
			s->gfx_block = amdgpu_device_ip_get_ip_block(adev, AMD_IP_BLOCK_TYPE_GFX);
			dev_info(adev->dev, "GFX: early init and firmware\n");
			r = s->gfx_block->version->funcs->early_init(s->gfx_block); if (r) goto finish;
		}
		s->ih_block = amdgpu_device_ip_get_ip_block(adev, AMD_IP_BLOCK_TYPE_IH);
		s->dma_block = amdgpu_device_ip_get_ip_block(adev, AMD_IP_BLOCK_TYPE_SDMA);
		r = s->ih_block->version->funcs->early_init(s->ih_block); if (r) goto finish;
		r = s->dma_block->version->funcs->early_init(s->dma_block); if (r) goto finish;
		s->sdma_early = true;
		r = amdgpu_wb_init(adev); if (r) goto finish;
		s->wb = true;
		r = s->ih_block->version->funcs->sw_init(s->ih_block); if (r) goto finish;
		s->ih_sw = true;
		adev->irq.ih.use_doorbell = false;
		r = s->dma_block->version->funcs->sw_init(s->dma_block); if (r) goto finish;
		s->sdma_sw = true;
		/* The first acceptance uses upstream's register WPTR path, without
		 * granting or advertising a doorbell aperture to clients. */
		adev->sdma.instance[0].ring.use_doorbell = false;
		if (graphics) {
			dev_info(adev->dev, "GFX: software init\n");
			r = s->gfx_block->version->funcs->sw_init(s->gfx_block); if (r) goto finish;
			s->gfx_sw = true;
			r = gpud_dmub_request(adev); if (r) goto finish;
			dev_info(adev->dev, "PSP: firmware handoff\n");
			r = gpud_psp_start(adev);
			if (r) { dev_err(adev->dev, "PSP: handoff failed %d\n", r); abort(); }
			s->psp = true;
			s->psp_allocated = true;
			adev->nbio.funcs->enable_doorbell_aperture(adev, true);
			adev->nbio.funcs->enable_doorbell_selfring_aperture(adev, true);
			s->doorbell = true;
		}
		r = f->late_init(&s->block); if (r) goto finish;
		s->vm_irq = true;
		s->ih_hw = true;
		r = s->ih_block->version->funcs->hw_init(s->ih_block); if (r) goto finish;
		r = amdgpu_irq_get(adev, &adev->sdma.trap_irq, 0); if (r) goto finish;
		s->sdma_irq = true;
		if (graphics) for (unsigned i = 0; i < adev->num_rings; i++) {
			struct amdgpu_ring *ring = adev->rings[i];
			if (ring->funcs->type == AMDGPU_RING_TYPE_SDMA) continue;
			r = amdgpu_irq_get(adev, ring->fence_drv.irq_src, ring->fence_drv.irq_type); if (r) goto finish;
			s->ring_irq[i] = true;
		}
		irq_context_init(&s->irq, adev);
		if (pthread_create(&s->thread, NULL, irq_worker, &s->irq)) { r = -EIO; goto finish; }
		s->worker = true;
		s->sdma_hw = true;
		r = s->dma_block->version->funcs->hw_init(s->dma_block); if (r) goto finish;
		dev_info(adev->dev, "SDMA: GPU ring write to host memory passed\n");
		r = gpud_ib_pool_init(adev); if (r) goto finish;
		r = amdgpu_ring_test_ib(&adev->sdma.instance[0].ring, HZ); if (r) goto finish;
		dev_info(adev->dev, "SDMA: indirect-buffer write and fence passed\n");
		if (graphics) {
			dev_info(adev->dev, "GFX: hardware init\n");
			gpud_vangogh_gfx_status(adev);
			r = gpud_vangogh_smu_probe(adev); if (r) goto finish;
			r = s->gfx_block->version->funcs->hw_init(s->gfx_block);
			if (r) { gpud_vangogh_gfx_status(adev); dev_err(adev->dev, "GFX: hardware init failed %d\n", r); abort(); }
			s->gfx_hw = true;
			r = gpud_vangogh_pm_init(adev); if (r) goto finish;
			s->pm = true;
			r = gpud_device_ib_tests(adev, HZ); if (r) goto finish;
			dev_info(adev->dev, "GFX: all graphics and compute IB tests passed\n");
			/* The low range above 512 GiB, then the start of the high range, where RADV puts its 32-bit buffers. */
			r = client_vm_test(adev, 0x8000000000, 0x9000000000); if (r) goto finish;
			r = client_vm_test(adev, AMDGPU_GMC_HOLE_END, AMDGPU_GMC_HOLE_END + 0x9000000000); if (r) goto finish;
			/* The firmware display doesn't need DMUB, so this doesn't fail the device. */
			int dmub = gpud_dmub_start(adev);
			if (dmub) dev_err(adev->dev, "DMUB: start failed %d; firmware display kept\n", dmub);
		}
	}
	if (retained && graphics && !r) {
		extern void gpud_vram_init(struct amdgpu_device *, u64);
		extern u64 gpud_client_vram_start, gpud_gtt_size;
		r = amdgpu_atomfirmware_get_clock_info(adev);
		if (r || !adev->clock.spll.reference_freq) { r = -EINVAL; goto finish; }
		gpud_vram_init(adev, gpud_client_vram_start);
		gpud_gtt_size = 1ULL << 30;
		for (unsigned i = 0; i < adev->num_ip_blocks; i++) {
			adev->ip_blocks[i].status.valid = true;
			adev->ip_blocks[i].status.sw = true;
			adev->ip_blocks[i].status.hw = true;
		}
		/* A worker fault cannot become a successful initialization or release
		 * the caller's boxed callbacks/MMIO while hardware ownership is live. */
		if (atomic_read(&s->irq.error)) {
			s->power_state = VANGOGH_FAILED;
			dev_err(adev->dev, "IRQ initialization fault %d; backing retained until reset\n", atomic_read(&s->irq.error));
			for (;;) pause();
		}
		adev->accel_working = true;
		struct drm_amdgpu_info query = { .query = AMDGPU_INFO_DEV_INFO };
		struct drm_amdgpu_info_device device;
		r = gpud_info(adev, &query, &device, sizeof(device)); if (r) goto finish;
		dev_info(adev->dev, "Van Gogh: %u CUs, %u RBs, counter %u kHz\n",
			device.cu_active_number, device.num_rb_pipes, device.gpu_counter_freq);
		gpud_dc_start(adev);
		adev->gpud = s;
		*retained = adev;
		return 0;
	}
finish:
	return vangogh_finish(s, r);
}

static int vangogh_finish(struct vangogh_lifetime *s, int r)
{
	gpud_dmub_stop(s->adev);
	struct amdgpu_device *adev = s->adev;
	const struct amd_ip_funcs *f = s->block.version->funcs;
	BUG_ON(s->power_state == VANGOGH_FAILED || s->power_state == VANGOGH_TRANSITION);
	if (s->pm) gpud_vangogh_pm_fini(adev);
	if (s->gfx_hw) {
		s->gfx_block->version->funcs->hw_fini(s->gfx_block);
		u64 deadline = lkpi_ktime_ns() + 100000000;
		while (!s->gfx_block->version->funcs->is_idle(s->gfx_block)) {
			if (lkpi_ktime_ns() >= deadline) {
				dev_err(adev->dev, "GFX: queues did not become idle during shutdown\n");
				abort();
			}
			udelay(10);
		}
		dev_info(adev->dev, "GFX: queues stopped\n");
	}
	if (s->sdma_hw) {
		s->dma_block->version->funcs->hw_fini(s->dma_block);
		/* Linux's wait_for_idle helper reads four engines unconditionally.
		 * Van Gogh has one: use the instance-aware is_idle method instead. */
		u64 deadline = lkpi_ktime_ns() + 100000000;
		while (!s->dma_block->version->funcs->is_idle(s->dma_block)) {
			if (lkpi_ktime_ns() >= deadline) abort();
			udelay(10);
		}
	}
	if (s->psp) gpud_psp_stop(adev);
	else if (s->psp_allocated) gpud_psp_release(adev);
	if (s->worker) {
		atomic_set(&s->irq.stop, 1);
		if (pthread_join(s->thread, NULL)) {
			s->power_state = VANGOGH_FAILED;
			dev_err(adev->dev, "IRQ final join unverified; backing retained until reset\n");
			for (;;) pause();
		}
		if (!r && (atomic_read(&s->irq.error) || !s->irq.notifications)) r = -EIO;
		dev_info(adev->dev, "IH: %llu MSI notifications, status %d\n", (unsigned long long)s->irq.notifications, atomic_read(&s->irq.error));
	}
	if (s->sdma_irq) amdgpu_irq_put(adev, &adev->sdma.trap_irq, 0);
	for (unsigned i = 0; i < adev->num_rings; i++)
		if (s->ring_irq[i]) amdgpu_irq_put(adev, adev->rings[i]->fence_drv.irq_src, adev->rings[i]->fence_drv.irq_type);
	if (s->vm_irq) amdgpu_irq_put(adev, &adev->gmc.vm_fault, 0);
	if (s->ih_hw) s->ih_block->version->funcs->hw_fini(s->ih_block);
	/* The hardware is disabled and the IRQ worker joined before any backing
	 * is released. The native test does not leave a live ring behind. */
	if (s->sdma_sw) s->dma_block->version->funcs->sw_fini(s->dma_block);
	else if (s->sdma_early) amdgpu_sdma_destroy_inst_ctx(adev, true);
	if (s->gfx_sw) s->gfx_block->version->funcs->sw_fini(s->gfx_block);
	if (s->doorbell) {
		adev->nbio.funcs->enable_doorbell_selfring_aperture(adev, false);
		adev->nbio.funcs->enable_doorbell_aperture(adev, false);
	}
	if (s->ih_sw) {
		amdgpu_ih_ring_fini(adev, &adev->irq.ih);
		amdgpu_ih_ring_fini(adev, &adev->irq.ih_soft);
		s->ih_block->version->funcs->sw_fini(s->ih_block);
	}
	if (s->wb) amdgpu_wb_fini(adev);
	if (s->hw) {
		f->hw_fini(&s->block);
		for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++)
			if (test_bit(h, adev->vmhubs_mask) && (RREG32(adev->vmhub[h].vm_context0_cntl) & 1)) abort();
	}
	amdgpu_bo_free_kernel(&s->host, NULL, NULL);
	amdgpu_bo_free_kernel(&adev->mem_scratch.robj, NULL, NULL);
	if (s->sw) f->sw_fini(&s->block);
	dev_info(adev->dev, "GMC: test result %d; contexts disabled\n", r);
	if (s->atom_ready) amdgpu_atombios_fini(adev);
	if (adev) free(adev->mman.gtt_mgr_priv);
	free(adev);
	free(s);
	return r;
}

int gpud_vangogh_memory_test(const struct gpud_platform *platform, const struct gpud_device_info *info,
	const struct gpud_ip *ips, size_t count, const u32 geometry[22], const struct gpud_test_irq *event, int graphics)
{
	return vangogh_start(platform, info, ips, count, geometry, event, graphics, NULL);
}

struct amdgpu_device *gpud_vangogh_open(const struct gpud_platform *platform, const struct gpud_device_info *info,
	const struct gpud_ip *ips, size_t count, const u32 geometry[22], const struct gpud_test_irq *event)
{
	struct amdgpu_device *adev = NULL;
	if (vangogh_start(platform, info, ips, count, geometry, event, 1, &adev)) return NULL;
	return adev;
}

void gpud_vangogh_close(struct amdgpu_device *adev)
{
	BUG_ON(adev->asic_type != CHIP_VANGOGH || !adev->gpud);
	vangogh_finish(adev->gpud, 0);
}

static u32 gfx_power_status(struct amdgpu_device *adev)
{
	/* vangogh_ppt.c: always-on SMUIO, bits2:1. A snapshot is not a wake or
	 * exclusion guarantee: 0=off, 1=leaving, 2=notGFXOFF, 3=entering. */
	return RREG32(adev->reg_offset[SMUIO_HWIP][0][0] + 0x00c5);
}

struct gfx_idle_observation { u32 first, last, reads; };

static bool gfx_idle_observable(struct amdgpu_ip_block *block)
{
	struct amdgpu_device *adev = block->adev;
	struct vangogh_lifetime *s = adev->gpud;
	return adev->asic_type == CHIP_VANGOGH && s && s->gfx_block == block &&
		amdgpu_ip_version(adev, GC_HWIP, 0) == IP_VERSION(10, 3, 1) &&
		block->version == &gfx_v10_0_ip_block;
}

static bool gfx_idle_observed(struct amdgpu_ip_block *block,
			      struct gfx_idle_observation *observation)
{
	struct amdgpu_device *adev = block->adev;
	/* Exact gfx_v10_0_is_idle read/predicate for the guarded block above.
	 * Record its one returned word; do not read again. The installed RLC
	 * register table remains untouched (early_init replaces direct_access). */
	u32 value = RREG32_SOC15(GC, 0, mmGRBM_STATUS);
	if (!observation->reads) observation->first = value;
	observation->last = value;
	observation->reads++;
	return !REG_GET_FIELD(value, GRBM_STATUS, GUI_ACTIVE);
}

static int block_idle(struct amdgpu_ip_block *block)
{
	struct amdgpu_device *adev = block->adev;
	bool observe = gfx_idle_observable(block);
	struct gfx_idle_observation observation = { 0 };
	u64 deadline = lkpi_ktime_ns() + 100000000;
	while (!(observe ? gfx_idle_observed(block, &observation) :
		 block->version->funcs->is_idle(block))) {
		if (lkpi_ktime_ns() >= deadline) {
			if (observe) {
				u32 status = gfx_power_status(adev);
				dev_err(adev->dev, "GPU GFX idle refusal: observed_grbm_reads=%u first=%#x last=%#x smuio_gfx_misc=%#x gfxoff_state=%u\n",
					observation.reads, observation.first, observation.last,
					status, (status >> 1) & 3);
			}
			return -ETIMEDOUT;
		}
		udelay(10);
	}
	return 0;
}

/* The caller holds the server's exclusive request gate, including client
 * cleanup and display operations. No allocation is released by either path. */
int gpud_vangogh_suspend(struct amdgpu_device *adev)
{
	struct vangogh_lifetime *s = adev->gpud;
	const char *stage = "drain";
	int r;
	if (adev->asic_type != CHIP_VANGOGH || !s || s->power_state != VANGOGH_RUNNING ||
	    !s->gfx_hw || !s->sdma_hw || !s->psp || !s->pm) return -EINVAL;
	/* One deadline covers every ring, including the kernel's KIQ work. */
	u64 deadline = lkpi_ktime_ns() + 500000000;
	for (unsigned i = 0; i < adev->num_rings; i++) {
		u64 now = lkpi_ktime_ns();
		if (now >= deadline) return -ETIMEDOUT;
		r = gpud_fence_wait(adev, i, adev->rings[i]->fence_drv.sync_seq, deadline - now);
		if (r) return r;
	}
	s->power_state = VANGOGH_TRANSITION;
	gpud_dc_suspend();
	gpud_dmub_stop(adev);
	stage = "IRQ park";
	if (!s->worker || !s->irq.event || !s->ih_block ||
	    s->ih_block->version != &navi10_ih_ip_block || !adev->irq.ih.enabled ||
	    amdgpu_ip_version(adev, GC_HWIP, 0) != IP_VERSION(10, 3, 1) ||
	    adev->irq.ih1.ring_size || adev->irq.ih2.ring_size) { r = -EINVAL; goto failed; }
	r = irq_park(&s->irq); if (r) goto failed;
	adev->in_suspend = true;
	dev_info(adev->dev, "GPU IRQ parked: epoch %llu; CPU callbacks excluded, backing retained\n",
		(unsigned long long)atomic64_read(&s->irq.parked));
	/* PSP-loaded Linux IP order is SMU, GFX, SDMA; suspend walks it in
	 * reverse. Keep RLC active until both queue engines have stopped. */
	stage = "SDMA stop";
	r = s->dma_block->version->funcs->suspend(s->dma_block); if (r) goto failed;
	r = block_idle(s->dma_block); if (r) goto failed;
	s->sdma_hw = false;
	stage = "GFX stop";
	u32 gfx_status = gfx_power_status(adev);
	dev_info(adev->dev, "GPU pre-GFX stop: smuio_gfx_misc=%#x gfxoff_state=%u\n",
		gfx_status, (gfx_status >> 1) & 3);
	r = s->gfx_block->version->funcs->suspend(s->gfx_block); if (r) goto failed;
	r = block_idle(s->gfx_block); if (r) goto failed;
	s->gfx_hw = false;
	stage = "SMU RLC notification";
	r = gpud_vangogh_pm_suspend(adev); if (r) goto failed;
	/* SMU was notified before this RLC halt, matching its Van Gogh WA. */
	adev->gfx.rlc.funcs->stop(adev);
	/* GMC's early resume must use direct TLB invalidation before KIQ exists. */
	for (unsigned i = 0; i < adev->num_rings; i++) {
		struct amdgpu_ring *ring = adev->rings[i];
		ring->sched.ready = false;
		/* Resume starts drained queue descriptors at zero. In particular,
		 * SDMA's wptr polling must not consume the old shadow value. Fence
		 * slots and sequence counters remain untouched and monotonic. */
		ring->wptr = ring->wptr_old = ring->cached_rptr = 0;
		atomic64_set((atomic64_t *)ring->wptr_cpu_addr, 0);
		atomic64_set((atomic64_t *)ring->rptr_cpu_addr, 0);
		amdgpu_ring_clear_ring(ring);
	}
	stage = "PSP stop";
	r = gpud_psp_suspend(adev); if (r) goto failed;
	s->psp = false;
	stage = "interrupt sources";
	for (unsigned i = 0; i < adev->num_rings; i++) if (s->ring_irq[i]) {
		struct amdgpu_ring *ring = adev->rings[i];
		r = amdgpu_irq_put(adev, ring->fence_drv.irq_src, ring->fence_drv.irq_type); if (r) goto failed;
		s->ring_irq[i] = false;
	}
	r = amdgpu_irq_put(adev, &adev->sdma.trap_irq, 0); if (r) goto failed;
	s->sdma_irq = false;
	stage = "IH stop";
	r = s->ih_block->version->funcs->suspend(s->ih_block); if (r) goto failed;
	s->ih_hw = false;
	/* The same worker remains parked; no join, cancellation or thread replacement. */
	adev->nbio.funcs->enable_doorbell_selfring_aperture(adev, false);
	adev->nbio.funcs->enable_doorbell_aperture(adev, false);
	s->doorbell = false;
	stage = "GMC stop";
	r = s->block.version->funcs->suspend(&s->block); if (r) goto failed;
	s->hw = false;
	s->vm_irq = false;
	for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++)
		if (test_bit(h, adev->vmhubs_mask) && (RREG32(adev->vmhub[h].vm_context0_cntl) & 1)) {
			r = -EIO; goto failed;
		}
	s->power_state = VANGOGH_SUSPENDED;
	dev_info(adev->dev, "GPU suspend: queues, PSP, IH and GMC stopped; BOs and VMs retained\n");
	return 0;
failed:
	s->power_state = VANGOGH_FAILED;
	dev_err(adev->dev, "GPU suspend failed at %s: %d; backing retained\n", stage, r);
	return r;
}

int gpud_vangogh_resume(struct amdgpu_device *adev)
{
	struct vangogh_lifetime *s = adev->gpud;
	const char *stage = "GMC resume";
	int r;
	if (adev->asic_type != CHIP_VANGOGH || !s || s->power_state != VANGOGH_SUSPENDED) return -EINVAL;
	s->power_state = VANGOGH_TRANSITION;
	stage = "IRQ parked state";
	if (!s->worker || adev->irq.ih1.ring_size || adev->irq.ih2.ring_size) { r = -EINVAL; goto failed; }
	r = irq_parked_status(&s->irq); if (r) goto failed;
	stage = "GMC resume";
	adev->nbio.funcs->set_reg_remap(adev);
	adev->nbio.funcs->remap_hdp_registers(adev);
	r = s->block.version->funcs->resume(&s->block); if (r) goto failed;
	s->hw = true;
	for (unsigned h = 0; h < AMDGPU_MAX_VMHUBS; h++) if (test_bit(h, adev->vmhubs_mask)) {
		struct amdgpu_vmhub *hub = &adev->vmhub[h];
		u64 root = RREG32(hub->ctx0_ptb_addr_lo32) | ((u64)RREG32(hub->ctx0_ptb_addr_hi32) << 32);
		if (root != amdgpu_gmc_pd_addr(adev->gart.bo) || !(RREG32(hub->vm_context0_cntl) & 1)) {
			r = -EIO; goto failed;
		}
	}
	stage = "IH resume";
	r = s->ih_block->version->funcs->resume(s->ih_block); if (r) goto failed;
	s->ih_hw = true;
	/* Restore all hardware with the persistent worker still parked. */
	stage = "PSP resume";
	r = gpud_psp_resume(adev); if (r) goto failed;
	s->psp = true;
	adev->nbio.funcs->enable_doorbell_aperture(adev, true);
	adev->nbio.funcs->enable_doorbell_selfring_aperture(adev, true);
	s->doorbell = true;
	stage = "interrupt sources";
	r = s->block.version->funcs->late_init(&s->block); if (r) goto failed;
	s->vm_irq = true;
	r = amdgpu_irq_get(adev, &adev->sdma.trap_irq, 0); if (r) goto failed;
	s->sdma_irq = true;
	for (unsigned i = 0; i < adev->num_rings; i++) {
		struct amdgpu_ring *ring = adev->rings[i];
		if (ring->funcs->type == AMDGPU_RING_TYPE_SDMA) continue;
		r = amdgpu_irq_get(adev, ring->fence_drv.irq_src, ring->fence_drv.irq_type); if (r) goto failed;
		s->ring_irq[i] = true;
	}
	/* Match Linux phase2: PSP firmware is ready, then SMU, GFX and SDMA. */
	stage = "SMU resume";
	r = gpud_vangogh_pm_resume(adev); if (r) goto failed;
	stage = "GFX resume";
	/* in_suspend stays true through MQD restore, so drained rings restart
	 * from their backed-up descriptors rather than allocating new queues. */
	r = s->gfx_block->version->funcs->resume(s->gfx_block); if (r) goto failed;
	s->gfx_hw = true;
	stage = "SDMA resume";
	r = s->dma_block->version->funcs->resume(s->dma_block); if (r) goto failed;
	s->sdma_hw = true;
	stage = "IRQ resume permit";
	r = irq_resume_worker(&s->irq); if (r) goto failed;
	dev_info(adev->dev, "GPU IRQ running: epoch %llu; restored hardware, gate still held\n",
		(unsigned long long)atomic64_read(&s->irq.running));
	stage = "IB validation";
	for (unsigned i = 0; i < adev->num_rings; i++)
		if (!adev->rings[i]->sched.ready) { r = -EIO; goto failed; }
	u32 serviced = atomic_read(&s->irq.serviced);
	r = gpud_device_ib_tests(adev, 500); if (r) { r = -EIO; goto failed; }
	stage = "MSI delivery";
	u64 deadline = lkpi_ktime_ns() + 100000000;
	while ((u32)atomic_read(&s->irq.serviced) == serviced) {
		if (lkpi_ktime_ns() >= deadline) { r = -ETIMEDOUT; goto failed; }
		udelay(10);
	}
	r = atomic_read(&s->irq.error); if (r) goto failed;
	adev->in_suspend = false;
	int dmub = gpud_dmub_start(adev);
	if (dmub) dev_err(adev->dev, "DMUB: restart failed %d; firmware display kept\n", dmub);
	gpud_dc_resume(dmub);
	s->power_state = VANGOGH_RUNNING;
	dev_info(adev->dev, "GPU resume: all rings passed; BOs, VMs and fence sequences retained\n");
	return 0;
failed:
	s->power_state = VANGOGH_FAILED;
	dev_err(adev->dev, "GPU resume failed at %s: %d; backing retained\n", stage, r);
	return r;
}
