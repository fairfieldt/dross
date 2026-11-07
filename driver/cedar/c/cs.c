/* SPDX-License-Identifier: MIT */
#include "cs.h"
#include "evergreend.h"
/* The checker's one allocation is its track; it never nests. */
static struct { u64 storage[1024]; bool used; } track;
void *cedar_cs_track_alloc(size_t size) {
    if (track.used || size > sizeof(track.storage)) return NULL;
    track.used = true;
    for (size_t i = 0; i < size / 8 + 1; i++) track.storage[i] = 0;
    return track.storage;
}
void cedar_cs_track_free(void *p) { if (p) track.used = false; }
/* Waiting on a CRTC line is for X's DDX, and needs DRM CRTC objects; Mesa never emits it. */
int r600_cs_common_vline_parse(struct radeon_cs_parser *p, uint32_t *vline_start_end, uint32_t *vline_status) {
    (void)p; (void)vline_start_end; (void)vline_status;
    return -EINVAL;
}
/* One buffer a command stream names. Validated and pinned by the caller. */
struct cedar_reloc { u64 gpu_offset, size; u32 tiling; u32 pad; };
/* Check `ib` (a private copy) and write the patched commands to `out`. Upstream's
 * parser keeps every reference inside the named buffers and rejects registers
 * outside its table. `scratch` holds nrelocs entries of each table. */
int cedar_cs_check(struct radeon_device *rdev, u32 *ib, u32 *out, u32 length_dw, u32 *reloc_chunk, u32 reloc_dw,
                   const struct cedar_reloc *relocs, u32 nrelocs, struct radeon_bo_list *list, struct radeon_bo *bos,
                   u32 flags, bool dma) {
    if (!length_dw || reloc_dw != nrelocs*4) return -EINVAL;
    for (u32 i = 0; i < nrelocs; i++) {
        bos[i] = (struct radeon_bo){ .size = relocs[i].size, .tiling = relocs[i].tiling };
        list[i] = (struct radeon_bo_list){ .robj = &bos[i], .gpu_offset = relocs[i].gpu_offset, .tiling_flags = relocs[i].tiling };
    }
    for (u32 i = 0; i < length_dw; i++) out[i] = ib[i];
    struct radeon_cs_chunk ib_chunk = { .length_dw = length_dw, .kdata = ib };
    struct radeon_cs_chunk reloc_data = { .length_dw = reloc_dw, .kdata = reloc_chunk };
    struct radeon_cs_parser p = { .rdev = rdev, .relocs = list, .nrelocs = nrelocs, .chunk_ib = &ib_chunk,
        .chunk_relocs = &reloc_data, .family = rdev->family, .cs_flags = flags };
    p.ib.ptr = out;
    p.ib.length_dw = length_dw;
    return dma ? evergreen_dma_cs_parse(&p) : evergreen_cs_parse(&p);
}
size_t cedar_cs_scratch_list(void) { return sizeof(struct radeon_bo_list); }
size_t cedar_cs_scratch_bo(void) { return sizeof(struct radeon_bo); }
