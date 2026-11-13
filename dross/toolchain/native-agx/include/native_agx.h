#ifndef DROSS_NATIVE_AGX_H
#define DROSS_NATIVE_AGX_H
#include <stddef.h>
#include <stdint.h>

/* Internal C/Rust ABI. Negative returns are errno; no Linux handles cross it. */
int dross_agx_initialize(uint32_t channel);
int dross_agx_default_fd(void);
int dross_agx_fd_open(int fd);
int dross_agx_fd_duplicate(int fd, int minimum);
int dross_agx_fd_close(int fd);
int dross_agx_fd_valid(int fd);
int dross_agx_identity_word(int fd, uint32_t field, uint64_t *value);
int dross_agx_identity_text(int fd, uint32_t field, uint8_t *out, size_t capacity, size_t *length);
int dross_agx_copy_user(uint64_t address, uint8_t *bytes, size_t count, int write);
int dross_agx_rpc_body(int fd, uint16_t op, const uint8_t *body, size_t count,
                     uint8_t *reply, size_t capacity, size_t *reply_count);
int dross_agx_map_cookie(int fd, uint32_t bo, uint64_t *cookie);
int dross_agx_map(int fd, int64_t offset, size_t count, int prot, int flags, void **address);
int dross_agx_unmap(uint64_t address, size_t count);
int dross_agx_uapi_ioctl(int fd, uint32_t request, void *argument);

/* Borrowed only during the Rust ioctl wrapper's synchronous C projection.
 * This is never a wire token, descriptor or authority passed to the owner. */
struct dross_agx_call;
int dross_agx_uapi_project(const struct dross_agx_call *call, uint32_t request, void *argument);
int dross_agx_call_identity_word(const struct dross_agx_call *call, uint32_t field, uint64_t *value);
int dross_agx_call_identity_text(const struct dross_agx_call *call, uint32_t field,
                               uint8_t *out, size_t capacity, size_t *length);
int dross_agx_call_map_cookie(const struct dross_agx_call *call, uint32_t bo, uint64_t *cookie);
int dross_agx_call_rpc_body(const struct dross_agx_call *call, uint16_t op,
                          const uint8_t *body, size_t count, uint8_t *reply,
                          size_t capacity, size_t *reply_count);
/* A BO over the caller's own mapped Memory at `address`; whole 16 KiB granules. */
int dross_agx_call_import_host(const struct dross_agx_call *call, uint64_t address,
                             uint64_t size, uint32_t flags, uint32_t vm, uint32_t *bo);

/* Dross-private ioctl behind VK_EXT_external_memory_host. The owner pins the
 * Memory mapped at addr..addr+size; the caller keeps its mapping. */
struct dross_asahi_gem_import_host {
    uint64_t addr;
    uint64_t size;
    uint32_t flags;
    uint32_t vm_id;
    uint32_t handle;
    uint32_t pad;
};
#define DROSS_IOCTL_ASAHI_GEM_IMPORT_HOST \
    (0xc0000000u | ((uint32_t)sizeof(struct dross_asahi_gem_import_host) << 16) | ('d' << 8) | 0x7f)

enum agx_operation {
    AGX_HELLO=1, AGX_GET_CAP, AGX_GET_PARAMS, AGX_GET_TIME, AGX_VM_CREATE,
    AGX_VM_DESTROY, AGX_VM_BIND, AGX_BO_CREATE, AGX_BO_MAP, AGX_BO_CLOSE,
    AGX_OBJECT_BIND, AGX_OBJECT_UNBIND, AGX_QUEUE_CREATE, AGX_QUEUE_DESTROY,
    AGX_SUBMIT, AGX_SYNC_CREATE, AGX_SYNC_DESTROY, AGX_SYNC_RESET,
    AGX_SYNC_SIGNAL, AGX_SYNC_TRANSFER, AGX_SYNC_WAIT, AGX_SYNC_QUERY,
    AGX_BO_IMPORT,
};
#define AGX_MAX_BODY (1u << 20)
#define AGX_MAX_ARRAY 4096u
#endif
