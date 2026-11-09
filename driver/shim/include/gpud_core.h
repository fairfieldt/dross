/* SPDX-License-Identifier: MIT */
/*
 * The C side of gpud as the Rust side sees it: create a Southern Islands device on a platform (MMIO and VRAM
 * mappings, DMA allocation, config space, logging), bring its IP blocks up with Linux's code, and drive the rings.
 * Nothing here knows about VFIO; the callbacks are implemented by gpud-platform.
 */
#ifndef GPUD_CORE_H
#define GPUD_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct amdgpu_device;

struct gpud_nbio_info {
	uint32_t memsize, revision, hdp_request, hdp_done;
	uint32_t pcie_index, pcie_data, port_index, port_data;
};
/* Only NBIO 7.2.0 direct reads and register-offset queries; no device creation or writes. */
int gpud_nbio_probe(void *mmio, size_t length, const uint32_t *bases, size_t count,
		   uint32_t version, struct gpud_nbio_info *out);
struct gpud_hub_info {
	uint64_t framebuffer, physical;
	uint32_t gfx_pt, mm_pt, gfx_req, mm_req, gfx_fault, mm_fault;
};
/* Van Gogh GC 10.3.1 / MMHUB 2.3.0: framebuffer reads and CPU-side register-map initialization. */
int gpud_vangogh_hub_probe(void *mmio, size_t length,
	const uint32_t *gc, size_t gc_count, const uint32_t *mm, size_t mm_count,
	struct gpud_hub_info *out);

struct gpud_platform {
	void *ctx;
	/* level: 3 error, 4 warning, 5 notice, 6 info, 7 debug */
	void (*log)(void *ctx, int level, const char *msg);
	/* Zeroed, pinned host memory the device reaches at *iova; size is a multiple of 4096. */
	int (*dma_alloc)(void *ctx, size_t size, void **cpu, uint64_t *iova);
	void (*dma_free)(void *ctx, void *cpu, uint64_t iova, size_t size);
	/* PCI config space of the function: size 1, 2 or 4. */
	int (*config_read)(void *ctx, int offset, int size, uint32_t *value);
	int (*config_write)(void *ctx, int offset, int size, uint32_t value);
	/* CLOCK_MONOTONIC in ns if the host has it cheaper than clock_gettime(), or NULL. */
	uint64_t (*clock_ns)(void);
	/* Optional delegated firmware reader. Returned data uses this process's malloc/free. */
	int (*firmware_read)(void *ctx, const char *name, void **data, size_t *size);
};

struct gpud_device_info {
	void *mmio;		/* Register BAR: SI BAR2, Van Gogh BAR5 */
	size_t mmio_size;
	void *vram;		/* BAR0 mapping: the CPU's window on the start of VRAM */
	size_t vram_size;
	uint64_t vram_bar_addr; /* BAR0 bus address, as config space reports it */
	uint16_t vendor, device, subsystem_vendor, subsystem_device;
	uint8_t revision;
	uint8_t bus, devfn;
	const char *firmware_dir; /* holds amdgpu/tahiti_*.bin */
	const uint8_t *bios;	  /* the VBIOS image (ACPI VFCT), or NULL: then no power management */
	size_t bios_size;
	void *doorbell;
	size_t doorbell_size;
	uint64_t doorbell_bar_addr;
};

struct gpud_ip {
	uint32_t hw_id, instance, version, count;
	uint32_t bases[16];
};
struct gpud_test_irq {
	void *ctx;
	/* Positive = interrupt notification, zero = timeout, negative = error. */
	int (*wait)(void *ctx, uint32_t timeout_ms);
};
/* Bounded Van Gogh GMC/SDMA acceptance; graphics adds PSP, GFX and compute.
 * This path does not initialize SI hardware blocks. */
int gpud_vangogh_memory_test(const struct gpud_platform *, const struct gpud_device_info *,
	const struct gpud_ip *, size_t count, const uint32_t geometry[22], const struct gpud_test_irq *, int graphics);
/* Fully initialized device; caller retains every input until close returns.
 * Close stops/joins the IRQ worker before releasing any device backing. */
struct amdgpu_device *gpud_vangogh_open(const struct gpud_platform *, const struct gpud_device_info *,
	const struct gpud_ip *, size_t, const uint32_t geometry[22], const struct gpud_test_irq *);
void gpud_vangogh_close(struct amdgpu_device *);
/* Caller excludes every request/retirement and restores firmware scanout.
 * These retain all device/client backing. A partial failure must quarantine
 * that backing; do not close/reallocate a failed device. */
int gpud_dmub_request(struct amdgpu_device *);
int gpud_dmub_start(struct amdgpu_device *);
void gpud_dmub_stop(struct amdgpu_device *);
struct dmub_srv *gpud_dmub_service(void);
/* Display Core (dc_dm.c): off unless gpud serve asks. The test holds up serving for about 16 s. */
void gpud_dc_set_mode(bool enabled);
void gpud_dc_start(struct amdgpu_device *);
/* Both run under the request gate, around DMUB's stop and start. Neither can fail the GPU's transition. */
void gpud_dc_suspend(void);
void gpud_dc_resume(int dmub_status);
bool gpud_dc_programmed(void);
struct amdgpu_device *gpud_dc_adev(void);
void gpud_dc_unexpected(const char *name);
int gpud_vangogh_suspend(struct amdgpu_device *);
int gpud_vangogh_resume(struct amdgpu_device *);
/* Read-only ATOM scratch6/7 at the firmware-reported, range-checked base.
 * Caller holds the request gate and has restored PCI D0/BAR decoding. */
int gpud_vangogh_bios_scratch(struct amdgpu_device *, uint32_t *base, uint32_t values[2]);

struct amdgpu_device *gpud_device_create(const struct gpud_platform *platform, const struct gpud_device_info *info);
/* Runs every supported IP block's early, software, hardware and late init in amdgpu's order. 0 or -errno. */
int gpud_device_init(struct amdgpu_device *adev);
/* An IB test (a scratch write or a write-back slot) on every ready ring; the number of rings that failed. */
int gpud_device_ib_tests(struct amdgpu_device *adev, long timeout_ms);
/* Drains the interrupt ring; call when the MSI fires. Returns how many entries were processed. */
int gpud_irq_process(struct amdgpu_device *adev);
void gpud_device_fini(struct amdgpu_device *adev);
/* Logs the registers that tell why a ring stalled (CP, RLC, ring pointers, GART, VM faults) and the rings' state. */
void gpud_debug_dump(struct amdgpu_device *adev);
/* Logs a ring that has made no progress for this long: its fences, whose jobs are on it, and the engine's state. */
void gpud_ring_stall_report(struct amdgpu_device *adev, int ring_key, uint64_t stalled_ms);

struct gpud_display_info {
    uint32_t index,width,height,pitch,control,swap,frame,flags;
    uint64_t base,bytes;
};
void gpud_display_capture(struct amdgpu_device *adev);
int gpud_display_info(struct amdgpu_device *adev,unsigned index,struct gpud_display_info *out);
int gpud_display_reservation(unsigned which,uint64_t *offset,uint64_t *size);
void gpud_display_pm(struct amdgpu_device *adev);
int gpud_display_acquire(struct amdgpu_device *adev,unsigned index,void **cpu,uint64_t *bytes);
int gpud_display_upload(struct amdgpu_device *adev,unsigned index,unsigned buffer,int *ring,uint64_t *sequence);
int gpud_display_flip(struct amdgpu_device *adev,unsigned index,unsigned buffer,uint32_t *frame);
int gpud_display_release(struct amdgpu_device *adev,unsigned index);
/* DCN registers and completion remain with the native scanout guard. These
 * helpers share only the staging/copy allocator with the DCE adapter. */
int gpud_display_configure_vangogh(struct amdgpu_device *,const struct gpud_display_info *);
int gpud_display_buffer(struct amdgpu_device *,unsigned index,unsigned buffer,uint64_t *address);
int gpud_display_retire_vangogh(struct amdgpu_device *,unsigned index);

/* ---- clients ---- */
struct gpud_vm;
struct drm_amdgpu_info;

struct gpud_ib {
	uint64_t va;	  /* in the client's VM */
	uint32_t size_dw;
	uint32_t flags;	  /* AMDGPU_IB_FLAG_* */
};

/* A client address space on VMID vmid (1-15). */
struct gpud_vm *gpud_vm_create(struct amdgpu_device *adev, unsigned vmid);
/* Only after all work using this VM/BO has completed. Returns address ranges. */
void gpud_vm_destroy(struct gpud_vm *vm);
struct amdgpu_bo;
void gpud_bo_retire_kernel(struct amdgpu_device *adev,struct amdgpu_bo **bo);
/* Maps [va, va+size) to a VRAM offset, or to an IOVA when pte_flags has AMDGPU_PTE_SYSTEM. */
int gpud_vm_map(struct gpud_vm *vm, uint64_t va, uint64_t size, uint64_t addr, uint64_t pte_flags);
int gpud_vm_unmap(struct gpud_vm *vm, uint64_t va, uint64_t size);
/* Client VRAM (offsets from the start of VRAM, above gpud's kernel objects). */
int gpud_vram_alloc(struct amdgpu_device *adev, uint64_t size, uint64_t align, uint64_t *offset);
void gpud_vram_free(struct amdgpu_device *adev, uint64_t offset, uint64_t size);
/* The ring index for a DRM IP type (AMDGPU_HW_IP_*) and ring, or -EINVAL. */
int gpud_ring_for(struct amdgpu_device *adev, uint32_t ip_type, uint32_t ring);
/* Runs IBs on a ring in a VM (or without one); the fence's sequence number goes to *seq. */
int gpud_submit(struct amdgpu_device *adev, int ring, struct gpud_vm *vm, const struct gpud_ib *ibs, unsigned n,
		uint64_t *seq);
/* 0 once ring has completed seq, -ETIME after timeout_ns (negative: no limit). */
int gpud_fence_wait(struct amdgpu_device *adev, int ring, uint64_t seq, int64_t timeout_ns);
uint64_t gpud_fence_read(struct amdgpu_device *adev, int ring);
/* An AMDGPU_INFO query, answered into out (size bytes). */
int gpud_info(struct amdgpu_device *adev, const struct drm_amdgpu_info *query, void *out, uint32_t size);

/* Rings by index, for status and submission. */
int gpud_ring_count(struct amdgpu_device *adev);
const char *gpud_ring_name(struct amdgpu_device *adev, int ring);
int gpud_ring_ready(struct amdgpu_device *adev, int ring);
int gpud_ring_type(struct amdgpu_device *adev, int ring); /* AMDGPU_RING_TYPE_* */

#ifdef __cplusplus
}
#endif
#endif
