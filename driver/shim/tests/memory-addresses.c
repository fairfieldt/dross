/* SPDX-License-Identifier: MIT */
/* CPU-only checks for the fixed BO placement bridge to Linux GMC. */
#include "amdgpu.h"
#include <assert.h>

static int calls;
static void check_pde(struct amdgpu_device *adev, int level, u64 *address, u64 *flags)
{
	assert(level == -1);
	if (*flags & AMDGPU_PTE_SYSTEM) {
		assert(*address == 0x10004000);
		assert(*flags == (AMDGPU_PTE_VALID | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED));
	} else {
		assert(*address == 0xf401000000);
		assert(*flags == AMDGPU_PTE_VALID);
		*address = amdgpu_gmc_vram_mc2pa(adev, *address);
	}
	calls++;
}

int main(void)
{
	struct amdgpu_device *adev = calloc(1, sizeof(*adev));
	const struct amdgpu_gmc_funcs funcs = { .get_vm_pde = check_pde };
	struct amdgpu_bo bo = { .adev = adev, .gpu_addr = 0xf401000000,
		.iova = 0x10004000, .domain = AMDGPU_GEM_DOMAIN_GTT };
	assert(adev);
	adev->asic_type = CHIP_TAHITI;
	assert(amdgpu_gmc_pd_addr(&bo) == bo.gpu_addr);
	assert(calls == 0);
	adev->asic_type = CHIP_VANGOGH;
	adev->gmc.gmc_funcs = &funcs;
	adev->gmc.vram_start = 0xf400000000;
	adev->vm_manager.vram_base_offset = 0x3c0000000;
	assert(amdgpu_gmc_pd_addr(&bo) == (0x10004000 | AMDGPU_PTE_VALID | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED));
	bo.domain = AMDGPU_GEM_DOMAIN_VRAM;
	assert(amdgpu_gmc_pd_addr(&bo) == (0x3c1000000 | AMDGPU_PTE_VALID));
	assert(calls == 2);
	free(adev);
	puts("memory-addresses: legacy, system DMA and VRAM translation passed");
	return 0;
}
