/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Offline vectors from the actual qualified modern Asahi UAPI. No device. */
#include <asahi_drm.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

_Static_assert(sizeof(struct drm_asahi_cmd_header) == 8, "qualified header");
_Static_assert(sizeof(struct drm_asahi_attachment) == 24, "qualified attachment");
_Static_assert(sizeof(struct drm_asahi_cmd_compute) == 64, "qualified compute");

static uint64_t wide(const uint8_t *p)
{
    uint64_t v;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int command(const uint8_t *pack, uint64_t attachment)
{
    const struct drm_asahi_cmd_header a = {
        .cmd_type = DRM_ASAHI_SET_COMPUTE_ATTACHMENTS,
        .size = sizeof(struct drm_asahi_attachment),
        .vdm_barrier = DRM_ASAHI_BARRIER_NONE,
        .cdm_barrier = DRM_ASAHI_BARRIER_NONE,
    };
    const struct drm_asahi_attachment b = {.pointer = attachment, .size = 160};
    const struct drm_asahi_cmd_header c = {
        .cmd_type = DRM_ASAHI_CMD_COMPUTE,
        .size = sizeof(struct drm_asahi_cmd_compute),
        .vdm_barrier = DRM_ASAHI_BARRIER_NONE,
        .cdm_barrier = DRM_ASAHI_BARRIER_NONE,
    };
    const struct drm_asahi_cmd_compute d = {
        .cdm_ctrl_stream_base = wide(pack + 176),
        .cdm_ctrl_stream_end = wide(pack + 64),
    };
    return fwrite(&a, 1, sizeof(a), stdout) != sizeof(a) ||
           fwrite(&b, 1, sizeof(b), stdout) != sizeof(b) ||
           fwrite(&c, 1, sizeof(c), stdout) != sizeof(c) ||
           fwrite(&d, 1, sizeof(d), stdout) != sizeof(d);
}

int main(int argc, char **argv)
{
    const uint32_t endian = 1;
    if (argc != 2 || *(const uint8_t *)&endian != 1)
        return 2;
    uint8_t pack[400];
    FILE *in = fopen(argv[1], "rb");
    if (!in)
        return 2;
    const size_t count = fread(pack, 1, sizeof(pack), in);
    const int extra = fgetc(in);
    const int failed = ferror(in);
    fclose(in);
    if (count != sizeof(pack) || extra != EOF || failed || memcmp(pack, "AGXFILL1", 8))
        return 2;
    if (command(pack, wide(pack + 40)) || command(pack, UINT64_C(0x1500020000)))
        return 1;
    uint8_t args[12];
    memcpy(args, pack + 336, sizeof(args));
    if (fwrite(args, 1, sizeof(args), stdout) != sizeof(args))
        return 1;
    const uint64_t target = UINT64_C(0x1500020010);
    memcpy(args, &target, sizeof(target));
    if (fwrite(args, 1, sizeof(args), stdout) != sizeof(args))
        return 1;
    return fflush(stdout) ? 1 : 0;
}
