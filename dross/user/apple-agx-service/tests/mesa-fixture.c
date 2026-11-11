/* Host-only layout/projection fixture against the pinned Mesa UAPI. No device access. */
#include <stddef.h>
#include <stdio.h>
#include <stdint.h>
#include "asahi_drm.h"
_Static_assert(sizeof(struct drm_asahi_cmd_header)==8,"command header");
_Static_assert(sizeof(struct drm_asahi_gem_bind_op)==32,"bind projection");
_Static_assert(sizeof(struct drm_asahi_sync)==16,"sync projection");
static int write_file(const char *path,const void *data,size_t bytes){FILE *f=fopen(path,"wb");if(!f)return 1;int err=fwrite(data,1,bytes,f)!=bytes;return fclose(f)||err;}
int main(int argc,char **argv){
    if(argc!=4)return 1;
    struct drm_asahi_gem_bind_op bind={.flags=DRM_ASAHI_BIND_READ|DRM_ASAHI_BIND_WRITE,.handle=7,.offset=16384,.range=32768,.addr=0x200000000ull};
    struct drm_asahi_sync sync={.sync_type=DRM_ASAHI_SYNC_TIMELINE_SYNCOBJ,.handle=9,.timeline_value=123};
    struct {struct drm_asahi_cmd_header header;struct drm_asahi_cmd_compute command;} compute={
        .header={.cmd_type=DRM_ASAHI_CMD_COMPUTE,.size=sizeof(struct drm_asahi_cmd_compute),.vdm_barrier=DRM_ASAHI_BARRIER_NONE,.cdm_barrier=DRM_ASAHI_BARRIER_NONE},
        .command={.cdm_ctrl_stream_base=0x200004000ull,.cdm_ctrl_stream_end=0x200004100ull,.ts.end={.handle=11,.offset=8}},
    };
    if(write_file(argv[1],&bind,sizeof(bind))||write_file(argv[2],&sync,sizeof(sync))||write_file(argv[3],&compute,sizeof(compute)))return 1;
    printf("{\"bind\":%zu,\"sync\":%zu,\"command_header\":%zu,\"compute\":%zu,\"render\":%zu,\"params\":%zu,\"compute_timestamp_offset\":%zu,\"hardware_operations\":0}\n",sizeof(bind),sizeof(sync),sizeof(compute.header),sizeof(compute.command),sizeof(struct drm_asahi_cmd_render),sizeof(struct drm_asahi_params_global),offsetof(struct drm_asahi_cmd_compute,ts));
    return 0;
}
