/* SPDX-License-Identifier: MIT */
/* The parser state Linux's Evergreen command checker needs, from v6.12 radeon.h,
 * and the two facts it asks of a buffer: its size and its tiling. */
#ifndef CEDAR_CS_H
#define CEDAR_CS_H
#include "radeon.h"
struct radeon_bo { u64 size; u32 tiling; };
struct radeon_bo_list { struct radeon_bo *robj; u64 gpu_offset; u32 tiling_flags; };
struct radeon_cs_chunk { u32 length_dw; u32 *kdata; };
struct radeon_cs_parser {
    void *dev;
    struct radeon_device *rdev;
    unsigned idx, nrelocs, dma_reloc_idx;
    struct radeon_bo_list *relocs;
    struct radeon_cs_chunk *chunk_ib, *chunk_relocs;
    struct radeon_ib ib, const_ib;
    void *track;
    unsigned family;
    int parser_error;
    u32 cs_flags, ring;
};
struct radeon_cs_packet { unsigned idx, type, reg, opcode; int count; unsigned one_reg_wr; };
static inline u32 radeon_get_ib_value(struct radeon_cs_parser *p, int idx) {
    return p->chunk_ib->kdata ? p->chunk_ib->kdata[idx] : p->ib.ptr[idx];
}
#define radeon_bo_size(bo) ((bo)->size)
int radeon_cs_packet_parse(struct radeon_cs_parser *, struct radeon_cs_packet *, unsigned);
bool radeon_cs_packet_next_is_pkt3_nop(struct radeon_cs_parser *);
void radeon_cs_dump_packet(struct radeon_cs_parser *, struct radeon_cs_packet *);
int radeon_cs_packet_next_reloc(struct radeon_cs_parser *, struct radeon_bo_list **, int);
int evergreen_cs_parse(struct radeon_cs_parser *);
int evergreen_dma_cs_parse(struct radeon_cs_parser *);
#define RADEON_CP_PACKET_GET_TYPE(h) (((h) >> 30) & 3)
#define RADEON_CP_PACKET_GET_COUNT(h) (((h) >> 16) & 0x3FFF)
#define R100_CP_PACKET0_GET_REG(h) (((h) & 0x1FFF) << 2)
#define R600_CP_PACKET0_GET_REG(h) (((h) & 0xFFFF) << 2)
#define RADEON_CP_PACKET0_GET_ONE_REG_WR(h) (((h) >> 15) & 1)
#define RADEON_CP_PACKET3_GET_OPCODE(h) (((h) >> 8) & 0xFF)
#define RADEON_PACKET3_NOP 0x10
/* Linux uapi radeon_drm.h. */
#define RADEON_CS_KEEP_TILING_FLAGS 0x01
#define RADEON_TILING_MACRO 0x1
#define RADEON_TILING_MICRO 0x2
#define RADEON_TILING_SWAP_16BIT 0x4
#define RADEON_TILING_R600_NO_SCANOUT RADEON_TILING_SWAP_16BIT
#define RADEON_TILING_SWAP_32BIT 0x8
#define RADEON_TILING_SURFACE 0x10
#define RADEON_TILING_MICRO_SQUARE 0x20
#define unlikely(c) (c)
#define max(a, b) ((a) > (b) ? (a) : (b))
static inline u32 roundup_pow_of_two(u32 v) { u32 r = 1; while (r < v) r <<= 1; return r; }
#define round_up(x, y) ((((x) - 1) | ((__typeof__(x))(y) - 1)) + 1)
#define roundup(x, y) ((((x) + ((y) - 1)) / (y)) * (y))
#define ALIGN(x, a) (((x) + ((__typeof__(x))(a) - 1)) & ~((__typeof__(x))(a) - 1))
#define BUILD_BUG_ON(c) _Static_assert(!(c), "")
#define dev_warn_ratelimited(...) ((void)0)
void evergreen_tiling_fields(unsigned tiling_flags, unsigned *bankw, unsigned *bankh, unsigned *mtaspect, unsigned *tile_split);
int r600_cs_common_vline_parse(struct radeon_cs_parser *, uint32_t *, uint32_t *);
int r600_dma_cs_next_reloc(struct radeon_cs_parser *, struct radeon_bo_list **);
unsigned r600_mip_minify(unsigned size, unsigned level);
#define printk(...) ((void)0)
#define dev_warn_once(...) ((void)0)
#define dev_warn(...) ((void)0)
#define pr_err(...) ((void)0)
#define DRM_DEBUG_DRIVER(...) ((void)0)
#define kzalloc(size, flags) cedar_cs_track_alloc(size)
#define kfree(p) cedar_cs_track_free(p)
#define GFP_KERNEL 0
#define ENOMEM 12
#define EPERM 1
#define ENOENT 2
void *cedar_cs_track_alloc(size_t);
void cedar_cs_track_free(void *);
#endif
