/* Qualify the native lifecycle checker's private canonical RPC constants and
 * owner parameter offsets against the exact pinned C definitions. */
#include <stddef.h>
#include <sys/mman.h>
#include <asahi_drm.h>
#include "native_agx.h"
_Static_assert(AGX_GET_PARAMS == 3, "GET_PARAMS canonical operation");
_Static_assert(AGX_GET_TIME == 4, "GET_TIME canonical operation");
_Static_assert(AGX_VM_CREATE == 5, "VM_CREATE canonical operation");
_Static_assert(AGX_BO_CREATE == 8, "BO_CREATE canonical operation");
_Static_assert(sizeof(struct drm_asahi_params_global) == 592, "params bytes");
_Static_assert(offsetof(struct drm_asahi_params_global, vm_start) == 552, "vm_start");
_Static_assert(offsetof(struct drm_asahi_params_global, vm_end) == 560, "vm_end");
_Static_assert(offsetof(struct drm_asahi_params_global, vm_kernel_min_size) == 568, "kernel min");
_Static_assert((PROT_READ | PROT_WRITE) == 3 && MAP_SHARED == 1, "ordinary CPU mapping");
_Static_assert(DRM_IOCTL_ASAHI_VM_CREATE == UINT32_C(0xc0186442), "VM create ioctl");
_Static_assert(sizeof(struct drm_asahi_vm_create) == 24, "VM create record");
_Static_assert(offsetof(struct drm_asahi_vm_create, vm_id) == 16, "VM create output");
