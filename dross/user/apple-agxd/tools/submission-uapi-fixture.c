/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Offline qualified-header vectors. No device or firmware operation. */
#include <asahi_drm.h>
#include <stdint.h>
#include <stdio.h>

_Static_assert(sizeof(struct drm_asahi_cmd_header) == 8, "qualified header");
_Static_assert(sizeof(struct drm_asahi_attachment) == 24, "qualified attachment");
_Static_assert(sizeof(struct drm_asahi_cmd_compute) == 64, "qualified compute");
_Static_assert(sizeof(struct drm_asahi_cmd_render) == 240, "qualified render");

static int record(uint16_t type, const void *p, uint16_t size, uint16_t r, uint16_t c)
{
    const struct drm_asahi_cmd_header h = {.cmd_type=type,.size=size,.vdm_barrier=r,.cdm_barrier=c};
    return fwrite(&h,1,sizeof(h),stdout)!=sizeof(h) || (size && fwrite(p,1,size,stdout)!=size);
}
int main(void)
{
    const uint32_t endian=1;
    if (*(const uint8_t *)&endian!=1) return 2;
    const struct drm_asahi_attachment v={.pointer=UINT64_C(0x1500090000),.size=65537};
    const struct drm_asahi_attachment f={.pointer=UINT64_C(0x15000b0000),.size=16384};
    const struct drm_asahi_attachment c={.pointer=UINT64_C(0x15000c0000),.size=128};
    const struct drm_asahi_attachment c2={.pointer=UINT64_C(0x15000d0000),.size=16};
    const struct drm_asahi_cmd_render r={
        .flags=DRM_ASAHI_RENDER_VERTEX_SCRATCH|DRM_ASAHI_RENDER_PROCESS_EMPTY_TILES
            |DRM_ASAHI_RENDER_NO_VERTEX_CLUSTERING|DRM_ASAHI_RENDER_DBIAS_IS_INT,
        .isp_zls_pixels=0x400040,.vdm_ctrl_stream_base=UINT64_C(0x1500000000),
        .vertex_helper={.binary=0x10001,.cfg=0x40,.data=UINT64_C(0x123456789abcdef0)},
        .fragment_helper={.binary=0x20001,.cfg=0x80,.data=UINT64_C(0xfedcba9876543210)},
        .isp_scissor_base=UINT64_C(0x1500040000),.isp_dbias_base=UINT64_C(0x1500050000),
        .isp_oclqry_base=UINT64_C(0x1500060000),
        .depth={.base=UINT64_C(0x1500010000),.comp_base=UINT64_C(0x1500020000),.stride=0x123400,.comp_stride=0x5678},
        .stencil={.base=UINT64_C(0x1500030000),.comp_base=UINT64_C(0x1500070000),.stride=0x456700,.comp_stride=0x9876},
        .zls_ctrl=UINT64_C(0x1122334455667788),.ppp_multisamplectl=UINT64_C(0x8877665544332211),
        .sampler_heap=UINT64_C(0x1500080000),.ppp_ctrl=0x10203040,
        .width_px=1367,.height_px=769,.layers=6,.sampler_count=8,
        .utile_width_px=16,.utile_height_px=16,.samples=4,.sample_size_B=16,
        .isp_merge_upper_x=0x3f800000,.isp_merge_upper_y=0x40000000,
        .bg={.usc=0x18004,.rsrc_spec=0x12345},.eot={.usc=0x20008,.rsrc_spec=0x23456},
        .partial_bg={.usc=0x24004,.rsrc_spec=0x34567},.partial_eot={.usc=0x28008,.rsrc_spec=0x45678},
        .isp_bgobjdepth=0x3f000000,.isp_bgobjvals=0x789abcde,
        .ts_vtx={.start={.handle=7,.offset=0},.end={.handle=8,.offset=8}},
        .ts_frag={.start={.handle=9,.offset=16},.end={.handle=10,.offset=24}},
    };
    const struct drm_asahi_cmd_compute p={.sampler_count=7,.cdm_ctrl_stream_base=UINT64_C(0x1500004000),
        .cdm_ctrl_stream_end=UINT64_C(0x150000402c),.sampler_heap=UINT64_C(0x1500080000),
        .helper={.binary=0x30001,.cfg=0x10040,.data=UINT64_C(0xfedcba9876543210)},
        .ts={.start={.handle=11,.offset=32},.end={.handle=12,.offset=40}}};
    const struct drm_asahi_cmd_compute p2={.cdm_ctrl_stream_base=UINT64_C(0x1500004000),
        .cdm_ctrl_stream_end=UINT64_C(0x150000402c),.helper={.cfg=0xdeadbeef,.data=UINT64_C(0x8877665544332211)},
        .ts={.end={.offset=1234}}};
    const uint16_t none=DRM_ASAHI_BARRIER_NONE;
    if (record(DRM_ASAHI_SET_VERTEX_ATTACHMENTS,&v,sizeof(v),none,none) ||
        record(DRM_ASAHI_SET_FRAGMENT_ATTACHMENTS,&f,sizeof(f),none,none) ||
        record(DRM_ASAHI_SET_COMPUTE_ATTACHMENTS,&c,sizeof(c),none,none) ||
        record(DRM_ASAHI_CMD_RENDER,&r,sizeof(r),0,0) ||
        record(DRM_ASAHI_CMD_COMPUTE,&p,sizeof(p),1,0) ||
        record(DRM_ASAHI_CMD_RENDER,&r,sizeof(r),1,1) ||
        record(DRM_ASAHI_SET_VERTEX_ATTACHMENTS,NULL,0,none,none) ||
        record(DRM_ASAHI_CMD_RENDER,&r,sizeof(r),none,1) ||
        record(DRM_ASAHI_CMD_COMPUTE,&p,sizeof(p),3,1) ||
        record(DRM_ASAHI_SET_COMPUTE_ATTACHMENTS,&c2,sizeof(c2),none,none) ||
        record(DRM_ASAHI_CMD_COMPUTE,&p2,sizeof(p2),3,2)) return 1;
    return fflush(stdout) ? 1 : 0;
}
