/* Offline fixed vectors only; no GPU allocation, admission or submission. */
#include <asahi_drm.h>
#include <stdint.h>
#include <stdio.h>

_Static_assert(sizeof(struct drm_asahi_cmd_render)==240,"pinned Mesa26 render ABI");
static struct drm_asahi_cmd_render parameters(unsigned many)
{
    struct drm_asahi_cmd_render p={
        .flags=many ? DRM_ASAHI_RENDER_VERTEX_SCRATCH|DRM_ASAHI_RENDER_PROCESS_EMPTY_TILES
                      |DRM_ASAHI_RENDER_NO_VERTEX_CLUSTERING|DRM_ASAHI_RENDER_DBIAS_IS_INT : 0,
        .isp_zls_pixels=0x400040,
        .vdm_ctrl_stream_base=UINT64_C(0x1500000000),
        .vertex_helper={.binary=many ? 0x10001 : 0,.cfg=many ? 0x40 : 0,
            .data=many ? UINT64_C(0x123456789abcdef0) : 0},
        .fragment_helper={.binary=many ? 0x20001 : 0,.cfg=many ? 0x80 : 0,
            .data=many ? UINT64_C(0xfedcba9876543210) : 0},
        .isp_scissor_base=UINT64_C(0x1500040000),
        .isp_dbias_base=UINT64_C(0x1500050000),
        .isp_oclqry_base=UINT64_C(0x1500060000),
        .zls_ctrl=many ? UINT64_C(0x1122334455667788) : 0,
        .ppp_multisamplectl=UINT64_C(0x8877665544332211),
        .sampler_heap=many ? UINT64_C(0x1500080000) : 0,
        .ppp_ctrl=0x10203040,
        .width_px=many ? 1367 : 640,.height_px=many ? 769 : 480,
        .layers=many ? 6 : 1,.sampler_count=many ? 8 : 0,
        .utile_width_px=many ? 16 : 32,.utile_height_px=many ? 16 : 32,
        .samples=many ? 4 : 1,.sample_size_B=many ? 16 : 4,
        .isp_merge_upper_x=0x3f800000,.isp_merge_upper_y=0x40000000,
        .bg={.usc=0x18004,.rsrc_spec=0x12345},
        .eot={.usc=0x20008,.rsrc_spec=0x23456},
        .partial_bg={.usc=0x24004,.rsrc_spec=0x34567},
        .partial_eot={.usc=0x28008,.rsrc_spec=0x45678},
        .isp_bgobjdepth=0x3f000000,.isp_bgobjvals=0x789abcde,
    };
    if (many) {
        p.depth=(struct drm_asahi_zls_buffer){.base=UINT64_C(0x1510000000),
            .comp_base=UINT64_C(0x1511000000),.stride=0x123400,.comp_stride=0x5678};
        p.stencil=(struct drm_asahi_zls_buffer){.base=UINT64_C(0x1520000000),
            .comp_base=UINT64_C(0x1521000000),.stride=0x456700,.comp_stride=0x9876};
        p.ts_vtx=(struct drm_asahi_timestamps){.start={.handle=7,.offset=0},.end={.handle=8,.offset=8}};
        p.ts_frag=(struct drm_asahi_timestamps){.start={.handle=9,.offset=16},.end={.handle=10,.offset=24}};
    }
    return p;
}
int main(void)
{
    const uint32_t endian=1;
    if (*(const uint8_t *)&endian!=1) return 2;
    for (unsigned i=0;i<2;++i) {
        const struct drm_asahi_cmd_render p=parameters(i);
        if (fwrite(&p,1,sizeof(p),stdout)!=sizeof(p)) return 2;
    }
    return fflush(stdout) ? 2 : 0;
}
