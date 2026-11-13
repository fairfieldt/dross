/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Exact Mesa UAPI at the C edge; only copied, pointer-free bodies reach Rust. */
#include "native_agx.h"
#include <asahi_drm.h>
#include <errno.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

_Static_assert(sizeof(struct drm_asahi_gem_bind_op) == 32, "pinned bind ABI");
_Static_assert(sizeof(struct drm_asahi_sync) == 16, "pinned sync ABI");
_Static_assert(sizeof(struct drm_asahi_cmd_header) == 8, "flat command header");
_Static_assert(sizeof(struct drm_asahi_attachment) == 24, "flat attachment ABI");

static int copy_in(uint64_t address, void *out, size_t count)
{ return dross_agx_copy_user(address, out, count, 0); }
static int copy_out(uint64_t address, const void *in, size_t count)
{ return dross_agx_copy_user(address, (uint8_t *)(uintptr_t)in, count, 1); }

/* Fixed-width little endian, without C padding or process-local pointers. */
static void put32(uint8_t *out, uint32_t value)
{ for (unsigned i=0; i<4; ++i) out[i] = value >> (8*i); }
static void put64(uint8_t *out, uint64_t value)
{ for (unsigned i=0; i<8; ++i) out[i] = value >> (8*i); }
static uint32_t get32(const uint8_t *in)
{ uint32_t value=0; for (unsigned i=0; i<4; ++i) value |= (uint32_t)in[i] << (8*i); return value; }
static uint64_t get64(const uint8_t *in)
{ uint64_t value=0; for (unsigned i=0; i<8; ++i) value |= (uint64_t)in[i] << (8*i); return value; }

static int rpc(const struct dross_agx_call *fd, uint16_t op, const uint8_t *body, size_t count,
               uint8_t *reply, size_t expected)
{
    size_t written=0;
    int status=dross_agx_call_rpc_body(fd, op, body, count, reply, expected, &written);
    return status < 0 ? status : written == expected ? 0 : -EPROTO;
}
static int one(const struct dross_agx_call *fd, uint16_t op, uint32_t handle)
{ uint8_t body[4]; put32(body, handle); return rpc(fd,op,body,4,NULL,0); }

#define LOAD(type) struct type a; int status=copy_in((uintptr_t)argument,&a,sizeof(a)); if (status<0) return status
#define STORE() return copy_out((uintptr_t)argument,&a,sizeof(a))
#define CHECK(expr) do { status=(expr); if (status<0) return status; } while (0)

static int version(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_version);
    uint64_t word;
    CHECK(dross_agx_call_identity_word(fd,0,&word)); a.version_major=(int)word;
    CHECK(dross_agx_call_identity_word(fd,1,&word)); a.version_minor=(int)word;
    CHECK(dross_agx_call_identity_word(fd,2,&word)); a.version_patchlevel=(int)word;
    size_t limits[3]={a.name_len,a.date_len,a.desc_len};
    char *pointers[3]={a.name,a.date,a.desc};
    size_t lengths[3];
    for (unsigned i=0; i<3; ++i) {
        uint8_t text[256];
        CHECK(dross_agx_call_identity_text(fd,i,text,sizeof(text),&lengths[i]));
        if (lengths[i]>sizeof(text)) return -EPROTO;
        size_t count=limits[i]<lengths[i] ? limits[i] : lengths[i];
        /* Linux permits a null buffer when only asking for its full length. */
        if (pointers[i]) CHECK(copy_out((uintptr_t)pointers[i],text,count));
    }
    a.name_len=lengths[0]; a.date_len=lengths[1]; a.desc_len=lengths[2];
    STORE();
}

static int get_cap(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_get_cap);
    uint8_t body[8],reply[8]; put64(body,a.capability);
    CHECK(rpc(fd,AGX_GET_CAP,body,8,reply,8)); a.value=get64(reply);
    STORE();
}
static int params(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_get_params);
    if (a.param_group || a.pad) return -EINVAL;
    if (a.size>AGX_MAX_BODY) return -E2BIG;
    /* Replies are inline, including the reported-size and byte-count words. */
    size_t capacity=(a.size<65496 ? a.size : 65496)+8, count=0;
    uint8_t *reply=malloc(capacity),body[4];
    if (!reply) return -ENOMEM;
    put32(body,(uint32_t)a.size);
    status=dross_agx_call_rpc_body(fd,AGX_GET_PARAMS,body,4,reply,capacity,&count);
    if (status>=0) {
        if (count<8 || count!=8+(uint64_t)get32(reply+4) || get32(reply+4)>a.size
            || get32(reply+4)>get32(reply)) status=-EPROTO;
        else {
            status=copy_out(a.pointer,reply+8,get32(reply+4));
            a.size=get32(reply);
            if (status>=0) status=copy_out((uintptr_t)argument,&a,sizeof(a));
        }
    }
    free(reply); return status;
}
static int time_query(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_get_time);
    if (a.flags) return -EINVAL;
    uint8_t reply[8]; CHECK(rpc(fd,AGX_GET_TIME,NULL,0,reply,8));
    a.gpu_timestamp=get64(reply); STORE();
}
static int vm_create(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_vm_create); if (a.pad) return -EINVAL;
    uint8_t body[16],reply[4]; put64(body,a.kernel_start); put64(body+8,a.kernel_end);
    CHECK(rpc(fd,AGX_VM_CREATE,body,16,reply,4)); a.vm_id=get32(reply); STORE();
}
static int vm_destroy(const struct dross_agx_call *fd, void *argument)
{ LOAD(drm_asahi_vm_destroy); if (a.pad) return -EINVAL; return one(fd,AGX_VM_DESTROY,a.vm_id); }
static int vm_bind(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_vm_bind); if (a.pad) return -EINVAL;
    if (!a.num_binds || a.num_binds>AGX_MAX_ARRAY) return -EINVAL;
    if (a.stride!=sizeof(struct drm_asahi_gem_bind_op)) return -ENOTSUP;
    size_t size=8+(size_t)a.num_binds*32;
    if (a.userptr>UINT64_MAX-(uint64_t)a.num_binds*a.stride) return -EFAULT;
    uint8_t *body=malloc(size); if (!body) return -ENOMEM;
    put32(body,a.vm_id); put32(body+4,a.num_binds);
    for (uint32_t i=0; i<a.num_binds; ++i) {
        struct drm_asahi_gem_bind_op bind;
        status=copy_in(a.userptr+(uint64_t)i*a.stride,&bind,sizeof(bind));
        if (status<0) break;
        if (bind.flags&~15u) { status=-ENOTSUP; break; }
        uint8_t *p=body+8+(size_t)i*32;
        put32(p,bind.flags); put32(p+4,bind.handle); put64(p+8,bind.offset);
        put64(p+16,bind.range); put64(p+24,bind.addr);
    }
    if (status>=0) status=rpc(fd,AGX_VM_BIND,body,size,NULL,0);
    free(body); return status;
}
static int bo_create(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_gem_create);
    if (a.pad || !a.size || a.size>UINT64_MAX-16383) return -EINVAL;
    if (a.flags&~3u) return -ENOTSUP;
    if (!(a.flags&DRM_ASAHI_GEM_VM_PRIVATE) && a.vm_id) return -EINVAL;
    uint8_t body[16],reply[12]; put64(body,a.size); put32(body+8,a.flags); put32(body+12,a.vm_id);
    CHECK(rpc(fd,AGX_BO_CREATE,body,16,reply,12));
    a.handle=get32(reply); a.size=get64(reply+4); STORE();
}
static int import_host(const struct dross_agx_call *fd, void *argument)
{
    LOAD(dross_asahi_gem_import_host);
    if (a.pad || !a.size || (a.addr|a.size)&16383u || a.addr>UINT64_MAX-a.size) return -EINVAL;
    if (a.flags&~3u) return -ENOTSUP;
    if (!(a.flags&DRM_ASAHI_GEM_VM_PRIVATE) && a.vm_id) return -EINVAL;
    CHECK(dross_agx_call_import_host(fd,a.addr,a.size,a.flags,a.vm_id,&a.handle));
    STORE();
}
static int bo_offset(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_gem_mmap_offset); if (a.flags) return -EINVAL;
    uint64_t cookie; CHECK(dross_agx_call_map_cookie(fd,a.handle,&cookie)); a.offset=cookie; STORE();
}
static int bo_close(const struct dross_agx_call *fd, void *argument)
{ LOAD(drm_gem_close); if (a.pad) return -EINVAL; return one(fd,AGX_BO_CLOSE,a.handle); }
static int object_bind(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_gem_bind_object); if (a.pad || a.vm_id) return -EINVAL;
    if (a.op==DRM_ASAHI_BIND_OBJECT_OP_UNBIND) {
        if (a.flags || a.handle || a.offset || a.range) return -EINVAL;
        return one(fd,AGX_OBJECT_UNBIND,a.object_handle);
    }
    if (a.op!=DRM_ASAHI_BIND_OBJECT_OP_BIND) return -EINVAL;
    if (a.flags!=DRM_ASAHI_BIND_OBJECT_USAGE_TIMESTAMPS) return -ENOTSUP;
    uint8_t body[20],reply[4]; put32(body,a.handle); put64(body+4,a.offset); put64(body+12,a.range);
    CHECK(rpc(fd,AGX_OBJECT_BIND,body,20,reply,4)); a.object_handle=get32(reply); STORE();
}
static int queue_create(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_queue_create); if (a.flags) return -EINVAL;
    uint8_t body[16],reply[4]; put32(body,a.vm_id); put32(body+4,a.priority); put64(body+8,a.usc_exec_base);
    CHECK(rpc(fd,AGX_QUEUE_CREATE,body,16,reply,4)); a.queue_id=get32(reply); STORE();
}
static int queue_destroy(const struct dross_agx_call *fd, void *argument)
{ LOAD(drm_asahi_queue_destroy); if (a.pad) return -EINVAL; return one(fd,AGX_QUEUE_DESTROY,a.queue_id); }
static int submit(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_asahi_submit); if (a.flags || a.pad) return -EINVAL;
    uint64_t n=(uint64_t)a.in_sync_count+a.out_sync_count;
    size_t size=16+n*16+a.cmdbuf_size;
    if (n>AGX_MAX_ARRAY || size>AGX_MAX_BODY || !a.cmdbuf_size) return -E2BIG;
    if (a.syncs>UINT64_MAX-n*sizeof(struct drm_asahi_sync)) return -EFAULT;
    uint8_t *body=malloc(size); if (!body) return -ENOMEM;
    put32(body,a.queue_id); put32(body+4,a.in_sync_count); put32(body+8,(uint32_t)n);
    for (uint32_t i=0; i<n; ++i) {
        struct drm_asahi_sync sync;
        status=copy_in(a.syncs+(uint64_t)i*sizeof(sync),&sync,sizeof(sync));
        if (status<0) break;
        if (sync.sync_type>DRM_ASAHI_SYNC_TIMELINE_SYNCOBJ || (!sync.sync_type && sync.timeline_value)) {
            status=-EINVAL; break;
        }
        uint8_t *p=body+12+(size_t)i*16;
        put32(p,sync.sync_type); put32(p+4,sync.handle); put64(p+8,sync.timeline_value);
    }
    put32(body+12+n*16,a.cmdbuf_size);
    if (status>=0) status=copy_in(a.cmdbuf,body+16+n*16,a.cmdbuf_size);
    /* The service codec checks the flat typed-command stream before sending. */
    if (status>=0) status=rpc(fd,AGX_SUBMIT,body,size,NULL,0);
    free(body); return status;
}
static int sync_create(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_syncobj_create); if (a.flags&~DRM_SYNCOBJ_CREATE_SIGNALED) return -ENOTSUP;
    uint8_t body[4],reply[4]; put32(body,a.flags!=0);
    CHECK(rpc(fd,AGX_SYNC_CREATE,body,4,reply,4)); a.handle=get32(reply); STORE();
}
static int sync_destroy(const struct dross_agx_call *fd, void *argument)
{ LOAD(drm_syncobj_destroy); if (a.pad) return -EINVAL; return one(fd,AGX_SYNC_DESTROY,a.handle); }

/* Copy the two pointer arrays into canonical Point records before the RPC. */
static int points(uint8_t *body, uint64_t handles, uint64_t values, uint32_t count, bool timeline)
{
    if (!count || count>AGX_MAX_ARRAY) return -EINVAL;
    if (handles>UINT64_MAX-(uint64_t)count*4 || (timeline && values>UINT64_MAX-(uint64_t)count*8)) return -EFAULT;
    for (uint32_t i=0; i<count; ++i) {
        uint32_t handle; uint64_t value=0;
        int status=copy_in(handles+(uint64_t)i*4,&handle,4); if (status<0) return status;
        if (timeline) { status=copy_in(values+(uint64_t)i*8,&value,8); if (status<0) return status; }
        put32(body+(size_t)i*12,handle); put64(body+(size_t)i*12+4,value);
    }
    return 0;
}
static int sync_array(const struct dross_agx_call *fd, void *argument, bool reset)
{
    LOAD(drm_syncobj_array); if (a.pad || !a.count_handles || a.count_handles>AGX_MAX_ARRAY) return -EINVAL;
    size_t size=(reset ? 4 : 8)+(size_t)a.count_handles*(reset ? 4 : 12);
    uint8_t *body=malloc(size); if (!body) return -ENOMEM;
    if (reset) {
        put32(body,a.count_handles);
        status=copy_in(a.handles,body+4,(size_t)a.count_handles*4);
    } else {
        put32(body,0); put32(body+4,a.count_handles);
        status=points(body+8,a.handles,0,a.count_handles,false);
    }
    if (status>=0) status=rpc(fd,reset ? AGX_SYNC_RESET : AGX_SYNC_SIGNAL,body,size,NULL,0);
    free(body); return status;
}
static int timeline_array(const struct dross_agx_call *fd, void *argument, bool query)
{
    LOAD(drm_syncobj_timeline_array);
    if (!a.count_handles || a.count_handles>AGX_MAX_ARRAY) return -EINVAL;
    if (a.flags&~(query ? DRM_SYNCOBJ_QUERY_FLAGS_LAST_SUBMITTED : 0u)) return -ENOTSUP;
    size_t size=8+(size_t)a.count_handles*(query ? 4 : 12);
    size_t reply_size=query ? 4+(size_t)a.count_handles*8 : 0;
    uint8_t *body=malloc(size),*reply=reply_size ? malloc(reply_size) : NULL;
    if (!body || (reply_size && !reply)) { free(body); free(reply); return -ENOMEM; }
    put32(body,query ? a.flags!=0 : 1); put32(body+4,a.count_handles);
    status=query ? copy_in(a.handles,body+8,(size_t)a.count_handles*4)
                 : points(body+8,a.handles,a.points,a.count_handles,true);
    if (status>=0) status=rpc(fd,query ? AGX_SYNC_QUERY : AGX_SYNC_SIGNAL,body,size,reply,reply_size);
    if (status>=0 && query) {
        if (get32(reply)!=a.count_handles) status=-EPROTO;
        else status=copy_out(a.points,reply+4,(size_t)a.count_handles*8);
    }
    free(body); free(reply); return status;
}
static int sync_transfer(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_syncobj_transfer); if (a.pad) return -EINVAL; if (a.flags) return -ENOTSUP;
    uint8_t body[24]; put32(body,a.src_handle); put64(body+4,a.src_point);
    put32(body+12,a.dst_handle); put64(body+16,a.dst_point);
    return rpc(fd,AGX_SYNC_TRANSFER,body,24,NULL,0);
}
static int wait_points(const struct dross_agx_call *fd, bool timeline, uint64_t handles, uint64_t values, uint32_t count,
                       uint32_t flags, int64_t timeout, uint32_t *first)
{
    if (!count || count>AGX_MAX_ARRAY) return -EINVAL;
    if ((flags&~7u) || (!timeline && (flags&DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE))) return -ENOTSUP;
    size_t size=20+(size_t)count*12;
    uint8_t *body=malloc(size),reply[4]; if (!body) return -ENOMEM;
    put32(body,timeline); put32(body+4,flags); put64(body+8,(uint64_t)timeout); put32(body+16,count);
    int status=points(body+20,handles,values,count,timeline);
    if (status>=0) status=rpc(fd,AGX_SYNC_WAIT,body,size,reply,4);
    if (status>=0) { *first=get32(reply); if (*first>=count) status=-EPROTO; }
    free(body); return status;
}
static int sync_wait(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_syncobj_wait); if (a.pad) return -EINVAL; if (a.deadline_nsec) return -ENOTSUP;
    CHECK(wait_points(fd,false,a.handles,0,a.count_handles,a.flags,a.timeout_nsec,&a.first_signaled));
    STORE();
}
static int timeline_wait(const struct dross_agx_call *fd, void *argument)
{
    LOAD(drm_syncobj_timeline_wait); if (a.pad) return -EINVAL; if (a.deadline_nsec) return -ENOTSUP;
    CHECK(wait_points(fd,true,a.handles,a.points,a.count_handles,a.flags,a.timeout_nsec,&a.first_signaled));
    STORE();
}

int dross_agx_uapi_project(const struct dross_agx_call *fd, uint32_t request, void *argument)
{
    /* The Rust wrapper owns the admitted File operation through final STORE. */
    switch (request) {
    case DRM_IOCTL_VERSION: return version(fd,argument);
    case DRM_IOCTL_GET_CAP: return get_cap(fd,argument);
    case DRM_IOCTL_ASAHI_GET_PARAMS: return params(fd,argument);
    case DRM_IOCTL_ASAHI_GET_TIME: return time_query(fd,argument);
    case DRM_IOCTL_ASAHI_VM_CREATE: return vm_create(fd,argument);
    case DRM_IOCTL_ASAHI_VM_DESTROY: return vm_destroy(fd,argument);
    case DRM_IOCTL_ASAHI_VM_BIND: return vm_bind(fd,argument);
    case DRM_IOCTL_ASAHI_GEM_CREATE: return bo_create(fd,argument);
    case DROSS_IOCTL_ASAHI_GEM_IMPORT_HOST: return import_host(fd,argument);
    case DRM_IOCTL_ASAHI_GEM_MMAP_OFFSET: return bo_offset(fd,argument);
    case DRM_IOCTL_ASAHI_GEM_BIND_OBJECT: return object_bind(fd,argument);
    case DRM_IOCTL_GEM_CLOSE: return bo_close(fd,argument);
    case DRM_IOCTL_ASAHI_QUEUE_CREATE: return queue_create(fd,argument);
    case DRM_IOCTL_ASAHI_QUEUE_DESTROY: return queue_destroy(fd,argument);
    case DRM_IOCTL_ASAHI_SUBMIT: return submit(fd,argument);
    case DRM_IOCTL_SYNCOBJ_CREATE: return sync_create(fd,argument);
    case DRM_IOCTL_SYNCOBJ_DESTROY: return sync_destroy(fd,argument);
    case DRM_IOCTL_SYNCOBJ_RESET: return sync_array(fd,argument,true);
    case DRM_IOCTL_SYNCOBJ_SIGNAL: return sync_array(fd,argument,false);
    case DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL: return timeline_array(fd,argument,false);
    case DRM_IOCTL_SYNCOBJ_QUERY: return timeline_array(fd,argument,true);
    case DRM_IOCTL_SYNCOBJ_TRANSFER: return sync_transfer(fd,argument);
    case DRM_IOCTL_SYNCOBJ_WAIT: return sync_wait(fd,argument);
    case DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT: return timeline_wait(fd,argument);
    /* No fd-backed external memory/sync or display authority was delegated. */
    case DRM_IOCTL_PRIME_HANDLE_TO_FD: case DRM_IOCTL_PRIME_FD_TO_HANDLE:
    case DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD: case DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE:
    case DRM_IOCTL_SYNCOBJ_EVENTFD: case DRM_IOCTL_GEM_FLINK: case DRM_IOCTL_GEM_OPEN:
    case DRM_IOCTL_SET_CLIENT_CAP: return -ENOTSUP;
    default: return -ENOTTY;
    }
}
