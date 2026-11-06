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
