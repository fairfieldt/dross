/* SPDX-License-Identifier: MIT */
/* Walk the generated hardware tables independently of the mapping code. */
#include "amdgpu.h"
#include "gpud_core.h"
#include "gmc_v10_0.h"
#include <assert.h>
extern int gpud_mem_create(struct amdgpu_device *, const struct gpud_device_info *);
extern u64 gpud_vm_pd_addr(struct gpud_vm *);

static u64 walk(struct amdgpu_device *a, u8 *vram, struct gpud_vm *vm, u64 va)
{
	u64 address = gpud_vm_pd_addr(vm) & a->gmc.pte_addr_mask;
	for (unsigned shift = 39; shift > 12; shift -= 9) {
		assert(address >= a->vm_manager.vram_base_offset);
		u64 *table = (void *)(vram + address - a->vm_manager.vram_base_offset);
		u64 entry = readq(&table[(va >> shift) & 511]);
		if (!(entry & AMDGPU_PTE_VALID)) return 0;
		assert((entry & ~a->gmc.pte_addr_mask) == AMDGPU_PTE_VALID);
		address = entry & a->gmc.pte_addr_mask;
	}
	u64 *table = (void *)(vram + address - a->vm_manager.vram_base_offset);
	return readq(&table[(va >> 12) & 511]);
}

int main(void)
{
	struct amdgpu_device *a = calloc(1, sizeof(*a));
	u8 *vram = calloc(1, 64 << 20); assert(a && vram);
	struct gpud_device_info info = { .vram = vram, .vram_size = 64 << 20 };
	a->asic_type = CHIP_VANGOGH;
	a->ip_versions[GC_HWIP][0] = IP_VERSION(10, 3, 1);
	a->ip_versions[MMHUB_HWIP][0] = IP_VERSION(2, 3, 0);
	a->ip_versions[UMC_HWIP][0] = IP_VERSION(10, 0, 0);
	struct amdgpu_ip_block b = { .adev = a, .version = &gmc_v10_0_ip_block };
	assert(!b.version->funcs->early_init(&b));
	a->gmc.vram_start = 0xf400000000;
	a->gmc.real_vram_size = 1ULL << 30;
	a->gmc.pte_addr_mask = 0x0000fffffffff000;
	a->vm_manager.vram_base_offset = 0x440000000;
	a->vm_manager.max_pfn = 1ULL << 36;
	a->vm_manager.num_level = 3; a->vm_manager.block_size = 9;
	assert(!gpud_mem_create(a, &info));
	struct gpud_vm *vm = gpud_vm_create(a, 1); assert(vm);
	u64 flags = AMDGPU_PTE_VALID | AMDGPU_PTE_READABLE | AMDGPU_PTE_WRITEABLE | AMDGPU_PTE_EXECUTABLE;
	u64 va = 0x80001ff000;
	assert(!gpud_vm_map(vm, va, 8192, 0x12340000, flags | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED));
	assert(walk(a, vram, vm, va) == (0x12340000 | flags | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED));
	assert(walk(a, vram, vm, va + 4096) == (0x12341000 | flags | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED));
	assert(!gpud_vm_map(vm, va, 4096, 0x2500000, flags));
	assert(walk(a, vram, vm, va) == (0x442500000 | flags));
	assert(!gpud_vm_unmap(vm, va, 4096) && !walk(a, vram, vm, va));
	assert(walk(a, vram, vm, va + 4096) & AMDGPU_PTE_SYSTEM);
	assert(!gpud_vm_map(vm, 0x8001000000, 65536, 0x2600000, flags));
	assert(walk(a, vram, vm, 0x8001000000) == (0x442600000 | flags | AMDGPU_PTE_FRAG(4)));
	assert(walk(a, vram, vm, 0x800100f000) == (0x44260f000 | flags | AMDGPU_PTE_FRAG(4)));
	assert(!gpud_vm_map(vm, 0xfffffffff000, 4096, 0x12340000, flags | AMDGPU_PTE_SYSTEM));
	assert(walk(a, vram, vm, 0xfffffffff000) == (0x12340000 | flags | AMDGPU_PTE_SYSTEM));
	assert(gpud_vm_map(vm, 0xfffffffff000, 8192, 0, flags) == -EINVAL);
	/* The first high address, as Client::va gives it to the tables, doesn't alias the low half. */
	assert(!gpud_vm_map(vm, AMDGPU_GMC_HOLE_END & AMDGPU_GMC_HOLE_MASK, 4096, 0x12340000, flags | AMDGPU_PTE_SYSTEM));
	assert(walk(a, vram, vm, AMDGPU_GMC_HOLE_START) == (0x12340000 | flags | AMDGPU_PTE_SYSTEM));
	assert(!walk(a, vram, vm, 0));
	assert(gpud_vm_unmap(vm, 0xfffffffffffff000, 8192) == -EINVAL);
	assert(gpud_vm_map(vm, va, 8192, (1ULL << 30) - 4096, flags) == -EINVAL);
	assert(gpud_vm_map(vm, va, 8192, 0xfffffffff000, flags | AMDGPU_PTE_SYSTEM) == -EINVAL);
	gpud_vm_destroy(vm); free(a->mman.gtt_mgr_priv);
	/* A limited carve-out forces table allocation failure. Existing mappings
	 * survive, and no prefix of the new range acquires valid leaf mappings. */
	info.vram_size = 17 << 20; assert(!gpud_mem_create(a, &info));
	vm = gpud_vm_create(a, 1); assert(vm);
	assert(!gpud_vm_map(vm, va, 4096, 0x2500000, flags));
	assert(gpud_vm_map(vm, 0x20000000000, 1ULL << 30, 0, flags) == -ENOMEM);
	assert(walk(a, vram, vm, va) == (0x442500000 | flags));
	assert(!walk(a, vram, vm, 0x20000000000));
	gpud_vm_destroy(vm); free(a->mman.gtt_mgr_priv);
	/* Southern Islands retains its MC directory and VRAM-offset leaf format. */
	a->asic_type = CHIP_TAHITI; a->gmc.vram_start = 0x40000000;
	a->vm_manager.max_pfn = 1ULL << 26; a->vm_manager.block_size = 18;
	info.vram_size = 64 << 20; assert(!gpud_mem_create(a, &info));
	vm = gpud_vm_create(a, 1); assert(vm);
	u64 root = gpud_vm_pd_addr(vm); assert(root >= 0x41000000 && root < 0x44000000);
	assert(!gpud_vm_map(vm, 0x100000000, 4096, 0x2500000, flags));
	u64 *pd = (void *)(vram + root - 0x40000000);
	u64 entry = readq(&pd[4]); assert(entry & 1);
	u64 *pt = (void *)(vram + (entry & ~0xfffULL) - 0x40000000);
	assert(readq(pt) == (0x2500000 | (flags & ~AMDGPU_PTE_EXECUTABLE)));
	gpud_vm_destroy(vm); free(a->mman.gtt_mgr_priv); free(a); free(vram);
	puts("VM tables: four-level physical PDEs, host/VRAM leaves, fragments, limits, allocation failure and SI format passed");
}
