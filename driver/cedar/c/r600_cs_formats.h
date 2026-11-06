/* SPDX-License-Identifier: MIT */
/* Linux v6.12 r600.h declarations the checker shares with r600_cs.c. */
#ifndef CEDAR_R600_CS_FORMATS_H
#define CEDAR_R600_CS_FORMATS_H
#include "radeon.h"
bool r600_fmt_is_valid_color(u32 format);
bool r600_fmt_is_valid_texture(u32 format, enum radeon_family family);
int r600_fmt_get_blocksize(u32 format);
int r600_fmt_get_nblocksx(u32 format, u32 w);
int r600_fmt_get_nblocksy(u32 format, u32 h);
#endif
