/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Compile against the qualified Mesa header, not copied structure definitions. */
#include "asahi_drm.h"
#include <stdio.h>
int main(void)
{
    const struct drm_asahi_params_global params = {
        .features=DRM_ASAHI_FEATURE_SOFT_FAULTS,
        .gpu_generation=14, .gpu_variant='G', .gpu_revision=0x10, .chip_id=0x8112,
        .num_dies=1, .num_clusters_total=1, .num_cores_per_cluster=10,
        .max_frequency_khz=1398000, .core_masks={0x3fa},
        .vm_start=0x4000, .vm_end=0x7fffff8000, .vm_kernel_min_size=0x20000000,
        .max_commands_per_submission=64, .max_attachments=16,
        .command_timestamp_frequency_hz=1000000000,
    };
    const unsigned char *bytes=(const unsigned char *)&params;
    for (size_t i=0;i<sizeof(params);i++) printf("%02x",bytes[i]);
    putchar('\n');
    return 0;
}
