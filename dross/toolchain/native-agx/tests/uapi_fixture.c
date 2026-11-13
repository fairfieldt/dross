/* CPU fixture only. No code in this file is linked into the native adapter. */
#include "native_agx.h"
#include <asahi_drm.h>
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>

/* Wide inert token detects accidental truncation back to a numeric fd. */
#define CALL_TOKEN UINT64_C(0x811200001024)
static int fixture_fd(const struct dross_agx_call *call)
{ assert((uintptr_t)call==CALL_TOKEN); return 1024; }

static unsigned calls;
static int wait_error;
static uint32_t word(const uint8_t *p)
{ return p[0] | (uint32_t)p[1]<<8 | (uint32_t)p[2]<<16 | (uint32_t)p[3]<<24; }
static uint64_t wide(const uint8_t *p) { return word(p) | (uint64_t)word(p+4)<<32; }
static void u32(uint8_t *p,uint32_t x) { for (unsigned i=0;i<4;++i) p[i]=x>>(i*8); }
static void u64(uint8_t *p,uint64_t x) { for (unsigned i=0;i<8;++i) p[i]=x>>(i*8); }

int dross_agx_fd_valid(int fd) { return fd==1024 ? 0 : -EBADF; }
int dross_agx_copy_user(uint64_t address,uint8_t *bytes,size_t count,int write)
{
    if (count && !address) return -EFAULT;
    if (count) {
        if (write) memcpy((void *)(uintptr_t)address,bytes,count);
        else memcpy(bytes,(void *)(uintptr_t)address,count);
    }
    return 0;
}
int dross_agx_call_identity_word(const struct dross_agx_call *call,uint32_t field,uint64_t *out)
{ int fd=fixture_fd(call); assert(fd==1024 && field<3); *out=field+1; return 0; }
int dross_agx_call_identity_text(const struct dross_agx_call *call,uint32_t field,uint8_t *out,size_t cap,size_t *len)
{
    int fd=fixture_fd(call);
    const char *values[]={"asahi","fixture","CPU fixture"}; assert(fd==1024 && field<3);
    *len=strlen(values[field]); memcpy(out,values[field],cap<*len ? cap : *len); return 0;
}
int dross_agx_call_map_cookie(const struct dross_agx_call *call,uint32_t bo,uint64_t *out)
{ int fd=fixture_fd(call); assert(fd==1024 && bo==55); *out=1ull<<32; return 0; }
int dross_agx_call_rpc_body(const struct dross_agx_call *call,uint16_t op,const uint8_t *body,size_t count,
                       uint8_t *reply,size_t capacity,size_t *reply_count)
{
    int fd=fixture_fd(call); assert(fd==1024); ++calls;
    if (op==AGX_SYNC_WAIT && wait_error) return wait_error;
    printf("%u:",op); for (size_t i=0;i<count;++i) printf("%02x",body[i]); puts("");
    *reply_count=0;
    switch (op) {
    case AGX_GET_CAP: assert(count==8 && wide(body)==DRM_CAP_SYNCOBJ_TIMELINE); u64(reply,1); *reply_count=8; break;
    case AGX_GET_PARAMS:
        assert(count==4 && word(body)==16); u32(reply,8); u32(reply+4,8); u64(reply+8,0x12345678abcdef00ull); *reply_count=16; break;
    case AGX_GET_TIME: assert(!count); u64(reply,0x100000004ull); *reply_count=8; break;
    case AGX_VM_CREATE: assert(count==16); u32(reply,23); *reply_count=4; break;
    case AGX_BO_CREATE:
        assert(count==16); u32(reply,55); u64(reply+4,(wide(body)+16383)&~16383ull); *reply_count=12; break;
    case AGX_OBJECT_BIND: assert(count==20); u32(reply,45); *reply_count=4; break;
    case AGX_QUEUE_CREATE: assert(count==16); u32(reply,37); *reply_count=4; break;
    case AGX_SYNC_CREATE: assert(count==4); u32(reply,17); *reply_count=4; break;
    case AGX_SYNC_WAIT: u32(reply,1); *reply_count=4; break;
    case AGX_SYNC_QUERY:
        assert(count==16 && word(body)==1 && word(body+4)==2);
        u32(reply,2); u64(reply+4,99); u64(reply+12,101); *reply_count=20; break;
    default: break;
    }
    assert(*reply_count<=capacity); return 0;
}

int dross_agx_call_import_host(const struct dross_agx_call *call,uint64_t address,uint64_t size,
                             uint32_t flags,uint32_t vm,uint32_t *bo)
{
    int fd=fixture_fd(call); assert(fd==1024 && address==0x40000 && size==0x8000 && flags==2 && vm==23);
    *bo=66; return 0;
}
/* Host fixture wrapper; production admits a real Rust File operation here. */
int dross_agx_uapi_ioctl(int fd,uint32_t request,void *argument)
{
    if (dross_agx_fd_valid(fd)<0) return -EBADF;
    return dross_agx_uapi_project((const struct dross_agx_call *)(uintptr_t)CALL_TOKEN,request,argument);
}

int main(void)
{
    char name[2]={0}; struct drm_version version={.name_len=2,.name=name};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_VERSION,&version));
    assert(version.version_major==1 && version.version_minor==2 && version.version_patchlevel==3);
    assert(version.name_len==5 && !memcmp(name,"as",2) && version.date_len==7 && version.desc_len==11);
    struct drm_get_cap cap={.capability=DRM_CAP_SYNCOBJ_TIMELINE};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_GET_CAP,&cap) && cap.value==1);
    uint8_t params[16]={0}; struct drm_asahi_get_params get={.pointer=(uintptr_t)params,.size=16};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_GET_PARAMS,&get) && get.size==8);
    assert(wide(params)==0x12345678abcdef00ull && !wide(params+8));
    struct drm_asahi_get_time time={0};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_GET_TIME,&time) && time.gpu_timestamp==0x100000004ull);
    struct drm_asahi_vm_create vm={.kernel_start=0x100000000ull,.kernel_end=0x140000000ull};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_VM_CREATE,&vm) && vm.vm_id==23);
    struct drm_asahi_gem_create bo={.size=256ull<<20,.flags=DRM_ASAHI_GEM_VM_PRIVATE,.vm_id=23};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_GEM_CREATE,&bo) && bo.handle==55 && bo.size==256ull<<20);
    struct drm_asahi_gem_mmap_offset offset={.handle=55};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_GEM_MMAP_OFFSET,&offset) && offset.offset==1ull<<32);
    struct dross_asahi_gem_import_host host={.addr=0x40000,.size=0x8000,.flags=2,.vm_id=23};
    assert(!dross_agx_uapi_ioctl(1024,DROSS_IOCTL_ASAHI_GEM_IMPORT_HOST,&host) && host.handle==66);
    struct dross_asahi_gem_import_host partial={.addr=0x40000,.size=0x4001,.flags=2,.vm_id=23};
    assert(dross_agx_uapi_ioctl(1024,DROSS_IOCTL_ASAHI_GEM_IMPORT_HOST,&partial)==-EINVAL);
    struct drm_asahi_gem_bind_op binds[2]={
        {.flags=DRM_ASAHI_BIND_READ|DRM_ASAHI_BIND_WRITE,.handle=55,.offset=16384,.range=32768,.addr=0x200000000ull},
        {.flags=DRM_ASAHI_BIND_UNBIND,.range=32768,.addr=0x200008000ull}};
    struct drm_asahi_vm_bind bind={.vm_id=23,.num_binds=2,.stride=sizeof(binds[0]),.userptr=(uintptr_t)binds};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_VM_BIND,&bind));
    struct drm_asahi_gem_bind_object object={.op=DRM_ASAHI_BIND_OBJECT_OP_BIND,
        .flags=DRM_ASAHI_BIND_OBJECT_USAGE_TIMESTAMPS,.handle=55,.offset=64,.range=128};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_GEM_BIND_OBJECT,&object) && object.object_handle==45);
    struct drm_asahi_queue_create queue={.vm_id=23,.priority=DRM_ASAHI_PRIORITY_MEDIUM,.usc_exec_base=0x300000000ull};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_QUEUE_CREATE,&queue) && queue.queue_id==37);
    struct drm_syncobj_create sync={.flags=DRM_SYNCOBJ_CREATE_SIGNALED};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_CREATE,&sync) && sync.handle==17);
    struct {struct drm_asahi_cmd_header header;struct drm_asahi_cmd_compute compute;} cmd={
        .header={.cmd_type=DRM_ASAHI_CMD_COMPUTE,.size=sizeof(struct drm_asahi_cmd_compute),
                 .vdm_barrier=DRM_ASAHI_BARRIER_NONE,.cdm_barrier=DRM_ASAHI_BARRIER_NONE},
        .compute={.cdm_ctrl_stream_base=0x400000000ull,.cdm_ctrl_stream_end=0x400000080ull}};
    struct drm_asahi_sync syncs[2]={{.sync_type=DRM_ASAHI_SYNC_SYNCOBJ,.handle=17},
        {.sync_type=DRM_ASAHI_SYNC_TIMELINE_SYNCOBJ,.handle=18,.timeline_value=99}};
    struct drm_asahi_submit submit={.syncs=(uintptr_t)syncs,.cmdbuf=(uintptr_t)&cmd,.queue_id=37,
        .in_sync_count=1,.out_sync_count=1,.cmdbuf_size=sizeof(cmd)};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_SUBMIT,&submit));
    uint32_t handles[2]={17,18}; uint64_t values[2]={99,101};
    struct drm_syncobj_array array={.handles=(uintptr_t)handles,.count_handles=2};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_RESET,&array));
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_SIGNAL,&array));
    struct drm_syncobj_timeline_array timeline={.handles=(uintptr_t)handles,.points=(uintptr_t)values,.count_handles=2};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL,&timeline));
    struct drm_syncobj_transfer transfer={.src_handle=17,.dst_handle=18,.src_point=99,.dst_point=101};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_TRANSFER,&transfer));
    struct drm_syncobj_wait wait={.handles=(uintptr_t)handles,.timeout_nsec=123456789,.count_handles=2,
        .flags=DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_WAIT,&wait) && wait.first_signaled==1);
    struct drm_syncobj_timeline_wait twait={.handles=(uintptr_t)handles,.points=(uintptr_t)values,
        .timeout_nsec=INT64_MAX,.count_handles=2,.flags=DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE|DRM_SYNCOBJ_WAIT_FLAGS_WAIT_ALL};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT,&twait) && twait.first_signaled==1);
    values[0]=values[1]=0; timeline.flags=DRM_SYNCOBJ_QUERY_FLAGS_LAST_SUBMITTED;
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_QUERY,&timeline) && values[0]==99 && values[1]==101);
    object=(struct drm_asahi_gem_bind_object){.op=DRM_ASAHI_BIND_OBJECT_OP_UNBIND,.object_handle=45};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_GEM_BIND_OBJECT,&object));
    struct drm_asahi_queue_destroy qdestroy={.queue_id=37};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_QUEUE_DESTROY,&qdestroy));
    struct drm_syncobj_destroy sdestroy={.handle=17};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_DESTROY,&sdestroy));
    struct drm_gem_close close={.handle=55};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_GEM_CLOSE,&close));
    struct drm_asahi_vm_destroy destroy={.vm_id=23};
    assert(!dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_VM_DESTROY,&destroy));
    /* No invalid pointer/unsupported operation reaches the transport. */
    unsigned before=calls;
    assert(dross_agx_uapi_ioctl(1023,DRM_IOCTL_VERSION,&version)==-EBADF);
    assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_VERSION,NULL)==-EFAULT);
    vm.pad=1; assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_VM_CREATE,&vm)==-EINVAL);
    bind.stride++; assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_VM_BIND,&bind)==-ENOTSUP);
    bind.stride--; bind.userptr=UINT64_MAX-2;
    assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_ASAHI_VM_BIND,&bind)==-EFAULT);
    array.count_handles=AGX_MAX_ARRAY+1;
    assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_RESET,&array)==-EINVAL);
    assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD,&sync)==-ENOTSUP);
    assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_PRIME_HANDLE_TO_FD,&sync)==-ENOTSUP);
    assert(dross_agx_uapi_ioctl(1024,0xdeadbeef,&sync)==-ENOTTY);
    assert(calls==before);
    wait_error=-62; assert(dross_agx_uapi_ioctl(1024,DRM_IOCTL_SYNCOBJ_WAIT,&wait)==-62);
    fputs("UAPI CPU fixture PASS\n",stderr);
}
