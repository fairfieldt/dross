/* SPDX-License-Identifier: MIT */
/* CPU-only checks for the fixed BO placement bridge to Linux GMC. */
#include "amdgpu.h"
#include <assert.h>
#if defined(DROSS_NATIVE_RUNTIME_CHECK) && defined(NDEBUG)
#error "native runtime acceptance requires active assertions"
#endif
#include "gmc_v10_0.h"
#include "amdgpu_atombios.h"
#include "amdgpu_atomfirmware.h"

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

int main(int argc, char **argv)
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
	/* Use the actual imported GMC table, not the routing callback above. */
	adev->gmc.gmc_funcs = NULL;
	adev->ip_versions[GC_HWIP][0] = IP_VERSION(10, 3, 1);
	adev->ip_versions[MMHUB_HWIP][0] = IP_VERSION(2, 3, 0);
	adev->ip_versions[UMC_HWIP][0] = IP_VERSION(10, 0, 0);
	struct amdgpu_ip_block block = { .adev = adev, .version = &gmc_v10_0_ip_block };
	assert(block.version->funcs->early_init(&block) == 0);
	assert(amdgpu_gmc_pd_addr(&bo) == (0x3c1000000 | AMDGPU_PTE_VALID));
	bo.domain = AMDGPU_GEM_DOMAIN_GTT;
	assert(amdgpu_gmc_pd_addr(&bo) == (0x10004000 | AMDGPU_PTE_VALID | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_SNOOPED));
	u64 address = 0xf401000000, flags = AMDGPU_PTE_VALID;
	adev->gmc.translate_further = true;
	adev->gmc.gmc_funcs->get_vm_pde(adev, AMDGPU_VM_PDB1, &address, &flags);
	assert(address == 0x3c1000000 && flags == (AMDGPU_PTE_VALID | AMDGPU_PDE_BFS(9)));
	address = 0x10004000; flags = AMDGPU_PTE_VALID | AMDGPU_PTE_SYSTEM;
	adev->gmc.gmc_funcs->get_vm_pde(adev, AMDGPU_VM_PDB0, &address, &flags);
	assert(address == 0x10004000 && flags == (AMDGPU_PTE_VALID | AMDGPU_PTE_SYSTEM | AMDGPU_PTE_TF));
	address = 0x10004000; flags = AMDGPU_PTE_VALID | AMDGPU_PDE_PTE;
	adev->gmc.gmc_funcs->get_vm_pde(adev, AMDGPU_VM_PDB0, &address, &flags);
	assert(address == 0x10004000 && flags == AMDGPU_PTE_VALID);
	if (argc == 2) {
		FILE *file = fopen(argv[1], "rb");
		assert(file && fseek(file, 0, SEEK_END) == 0);
		long bytes = ftell(file);
		assert(bytes > 0 && bytes <= (1 << 20) && fseek(file, 0, SEEK_SET) == 0);
		adev->bios = malloc(bytes); adev->bios_size = bytes;
		assert(adev->bios && fread(adev->bios, 1, bytes, file) == (size_t)bytes);
		fclose(file);
		adev->flags = AMD_IS_APU; adev->is_atom_fw = true;
		assert(amdgpu_atombios_init(adev) == 0);
		assert(amdgpu_atomfirmware_get_clock_info(adev) == 0);
		assert(adev->clock.spll.reference_freq > 0);
		printf("ATOM: reference clock %u0 kHz\n", adev->clock.spll.reference_freq);
		int width = 0, type = 0, vendor = 0;
		assert(amdgpu_gmc_get_vram_info(adev, &width, &type, &vendor) == 0);
		assert(width == 128 && type == AMDGPU_VRAM_TYPE_LPDDR5);
		int gfx = amdgpu_atomfirmware_get_gfx_info(adev);
		printf("ATOM: width %d type %d; GFX result %d SE %u SH/SE %u CU/SH %u\n", width, type, gfx,
			adev->gfx.config.max_shader_engines, adev->gfx.config.max_sh_per_se, adev->gfx.config.max_cu_per_sh);
		/* This VBIOS has no supported GFX geometry table; use GC discovery. */
		assert(gfx == -EINVAL);
		amdgpu_atombios_fini(adev);
		free(adev->bios);
	}
	free(adev);
	puts("memory-addresses: legacy, system DMA, VRAM and imported GMC PDE flags passed");
	return 0;
}
