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
