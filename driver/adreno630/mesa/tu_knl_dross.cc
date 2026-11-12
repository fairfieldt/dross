/* SPDX-License-Identifier: MIT
 * Finite native Turnip transport. GPU completion comes only from the Rust
 * CP Ready owner; this file implements no DRM ioctl or simulated GPU path.
 */
#include <atomic>
#include <new>
#include "tu_cs.h"
#include "tu_device.h"
#include "tu_knl.h"
#include "tu_queue.h"
#include "tu_entrypoints.h"
#include "tu_native_owner.h"
#include "vk_sync.h"
#include "vk_util.h"

extern "C" VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
dross_turnip_GetInstanceProcAddr(VkInstance instance, const char *name) {
   return tu_GetInstanceProcAddr(instance, name);
}

static VkResult lost(tu_device *dev, const char *where) {
   return vk_device_set_lost(&dev->vk, "native A630 %s failed", where);
}

/* CPU semaphore state is separate from GPU completion. queue_submit signals
 * it only after the real native submission has returned a fresh device fence.
 * No dummy sync type, unconditional wait success or fabricated signal path.
 */
struct native_sync { vk_sync base; std::atomic<uint64_t> value; };
static native_sync *ns(vk_sync *s) { return reinterpret_cast<native_sync *>(s); }
static VkResult sync_init(vk_device *, vk_sync *s, uint64_t initial) {
   new (&ns(s)->value) std::atomic<uint64_t>(initial);
   return VK_SUCCESS;
}
static void sync_finish(vk_device *, vk_sync *s) { ns(s)->value.~atomic(); }
static VkResult sync_signal(vk_device *, vk_sync *s, uint64_t value) {
   if (!(s->flags & VK_SYNC_IS_TIMELINE)) value = 1;
   auto &state = ns(s)->value;
   uint64_t old = state.load(std::memory_order_acquire);
   do {
      if (value < old) return VK_ERROR_UNKNOWN;
   } while (!state.compare_exchange_weak(old, value, std::memory_order_release,
                                         std::memory_order_acquire));
   return VK_SUCCESS;
}
static VkResult sync_reset(vk_device *, vk_sync *s) {
   ns(s)->value.store(0, std::memory_order_release);
   return VK_SUCCESS;
}
static VkResult sync_value(vk_device *, vk_sync *s, uint64_t *out) {
   *out = ns(s)->value.load(std::memory_order_acquire);
   return VK_SUCCESS;
}
static VkResult sync_move(vk_device *, vk_sync *dst, vk_sync *src) {
   ns(dst)->value.store(ns(src)->value.exchange(0, std::memory_order_acq_rel),
                         std::memory_order_release);
   return VK_SUCCESS;
}
static VkResult sync_wait(vk_device *, vk_sync *s, uint64_t value,
                          vk_sync_wait_flags flags, uint64_t deadline) {
   // This finite owner submits synchronously and publishes value only after
   // the real device fence. Its pending timeline is conservatively equal to
   // its completed timeline. An unsignaled zero-deadline poll still times out;
   // no WAIT_BEFORE_SIGNAL or unconditional ready state is advertised.
   (void)flags;
   if (!(s->flags & VK_SYNC_IS_TIMELINE)) value = 1;
   while (ns(s)->value.load(std::memory_order_acquire) < value) {
      if (dross_adreno_status()) return VK_ERROR_DEVICE_LOST;
      if (dross_adreno_now_ns() >= deadline) return VK_TIMEOUT;
      std::atomic_signal_fence(std::memory_order_seq_cst);
   }
   return VK_SUCCESS;
}
static const vk_sync_type native_sync_type = {
   .size = sizeof(native_sync),
   .features = vk_sync_features(VK_SYNC_FEATURE_BINARY | VK_SYNC_FEATURE_TIMELINE |
       VK_SYNC_FEATURE_GPU_WAIT | VK_SYNC_FEATURE_GPU_MULTI_WAIT |
       VK_SYNC_FEATURE_CPU_WAIT | VK_SYNC_FEATURE_CPU_RESET | VK_SYNC_FEATURE_CPU_SIGNAL |
       VK_SYNC_FEATURE_WAIT_PENDING),
   .init = sync_init, .finish = sync_finish, .signal = sync_signal,
   .get_value = sync_value, .reset = sync_reset, .move = sync_move, .wait = sync_wait,
};

static VkResult device_init(tu_device *dev) {
   return dross_adreno_status() ? lost(dev, "owner admission") : VK_SUCCESS;
}
static void device_finish(tu_device *) { /* Rust retains custody until reset. */ }
static VkResult device_status(tu_device *dev) {
   return dross_adreno_status() ? lost(dev, "status") : VK_SUCCESS;
}
static int gpu_timestamp(tu_device *, uint64_t *out) { return dross_adreno_timestamp(out); }
static int suspend_count(tu_device *, uint64_t *) { return -95; }
static int queue_new(tu_device *dev, tu_queue *q) {
   if (q->type != TU_QUEUE_GFX || q->priority || dross_adreno_status()) return -95;
   q->msm_queue_id = 0; q->fence = 0;
   return 0;
}
static void queue_close(tu_device *, tu_queue *) {}

static VkResult bo_init(tu_device *dev, vk_object_base *base, tu_bo **out,
                        uint64_t bytes, uint64_t iova, VkMemoryPropertyFlags memory,
                        tu_bo_alloc_flags flags, tu_sparse_vma *lazy, const char *name) {
   const uint32_t allowed = TU_BO_ALLOC_ALLOW_DUMP | TU_BO_ALLOC_GPU_READ_ONLY |
                            TU_BO_ALLOC_INTERNAL_RESOURCE;
   if (!bytes || bytes % 4096 || iova || lazy || (flags & ~allowed) ||
       (memory & ~(VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)))
      return VK_ERROR_FEATURE_NOT_PRESENT;
   auto *bo = static_cast<tu_bo *>(vk_zalloc(&dev->vk.alloc, sizeof(tu_bo), 8,
                                             VK_SYSTEM_ALLOCATION_SCOPE_DEVICE));
   if (!bo) return VK_ERROR_OUT_OF_HOST_MEMORY;
   dross_adreno_bo owned = {};
   int status = dross_adreno_bo_alloc(bytes, !!(flags & TU_BO_ALLOC_GPU_READ_ONLY), &owned);
   if (status) { vk_free(&dev->vk.alloc, bo); return status == -12 ? VK_ERROR_OUT_OF_DEVICE_MEMORY : lost(dev, "BO allocation"); }
   if (!owned.id || owned._reserved || owned.bytes < bytes || !owned.cpu ||
       (owned.cpu | owned.iova | owned.bytes) % 4096) {
      vk_free(&dev->vk.alloc, bo); return lost(dev, "BO descriptor");
   }
   bo->gem_handle = owned.id; bo->unique_id = owned.id;
   bo->size = owned.bytes; bo->iova = owned.iova;
   bo->map = reinterpret_cast<void *>(owned.cpu); bo->never_unmap = true;
   bo->refcnt = 1; bo->base = base;
   bo->name = tu_debug_bos_add(dev, bo->size, name);
   *out = bo;
   return VK_SUCCESS;
}
static VkResult bo_import(tu_device *, tu_bo **, uint64_t, tu_bo_alloc_flags, int) { return VK_ERROR_INVALID_EXTERNAL_HANDLE; }
static int bo_export(tu_device *, tu_bo *) { return -95; }
static VkResult bo_map(tu_device *, tu_bo *bo, void *placed) {
   return bo->map && (!placed || placed == bo->map) ? VK_SUCCESS : VK_ERROR_MEMORY_MAP_FAILED;
}
static void bo_allow_dump(tu_device *, tu_bo *) {}
static void bo_finish(tu_device *dev, tu_bo *bo) {
   // tu_bo_finish delegates reference ownership to the backend, exactly as
   // msm_bo_finish does. TU suballocators retain additional references.
   if (!p_atomic_dec_zero(&bo->refcnt)) return;
   if (dross_adreno_bo_retire(bo->gem_handle)) { lost(dev, "BO retirement"); return; }
   tu_debug_bos_del(dev, bo);
   vk_free(&dev->vk.alloc, bo);
}

struct native_submit { uint32_t count; bool invalid; dross_adreno_ib entries[32]; };
static void *submit_create(tu_device *dev) {
   return vk_zalloc(&dev->vk.alloc, sizeof(native_submit), 8, VK_SYSTEM_ALLOCATION_SCOPE_COMMAND);
}
static void submit_finish(tu_device *dev, void *s) { vk_free(&dev->vk.alloc, s); }
static void submit_entries(tu_device *, void *opaque, tu_cs_entry *entries, unsigned count) {
   auto *s = static_cast<native_submit *>(opaque);
   if (count > 32 - s->count) { s->invalid = true; return; }
   for (unsigned i = 0; i < count; i++) {
      const auto &e = entries[i];
      if (!e.bo || !e.size || (e.size | e.offset) % 4 ||
          e.offset > e.bo->size || e.size > e.bo->size - e.offset) {
         s->invalid = true; return;
      }
      s->entries[s->count++] = {e.bo->gem_handle, e.offset, e.size / 4, 0};
   }
}
static void submit_bind(tu_device *, void *s, tu_sparse_vma *, uint64_t, tu_bo *, uint64_t, uint64_t) {
   static_cast<native_submit *>(s)->invalid = true;
}
static VkResult queue_submit(tu_queue *q, void *opaque,
                             struct vk_sync_wait *waits, uint32_t wait_count,
                             struct vk_sync_signal *signals, uint32_t signal_count,
                             tu_u_trace_submission_data *trace) {
   auto *s = static_cast<native_submit *>(opaque);
   if (s->invalid || trace) return VK_ERROR_FEATURE_NOT_PRESENT;
   auto *dev = q->device;
   // A finite CPU wait, without stretching the independent whole-boot guard.
   uint64_t now = dross_adreno_now_ns();
   uint64_t deadline = now > UINT64_MAX - 1000000000 ? UINT64_MAX : now + 1000000000;
   VkResult result = vk_sync_wait_many(&dev->vk, wait_count, waits, VK_SYNC_WAIT_COMPLETE, deadline);
   if (result != VK_SUCCESS) return result;
   if (s->count) {
      uint32_t receipt = 0;
      if (dross_adreno_submit(s->entries, s->count, &receipt) || !receipt)
         return lost(dev, "IB/fence");
      q->fence = receipt;
   } else if (dross_adreno_status()) return lost(dev, "empty submission");
   for (uint32_t i = 0; i < signal_count; i++) {
      result = vk_sync_signal(&dev->vk, signals[i].sync, signals[i].signal_value);
      if (result != VK_SUCCESS) return result;
   }
   return VK_SUCCESS;
}
static VkResult queue_wait(tu_queue *q, uint32_t receipt, uint64_t timeout) {
   return receipt && dross_adreno_wait(receipt, timeout) ? lost(q->device, "fence receipt") : VK_SUCCESS;
}
static VkResult sparse_init(tu_device *, vk_object_base *, tu_sparse_vma *, uint64_t *, tu_sparse_vma_flags, uint64_t, uint64_t) {
   return VK_ERROR_FEATURE_NOT_PRESENT;
}
static void sparse_finish(tu_device *, tu_sparse_vma *) {}
static const tu_knl native_knl = {
   .name = "dross", .device_init = device_init, .device_finish = device_finish,
   .device_get_gpu_timestamp = gpu_timestamp, .device_get_suspend_count = suspend_count,
   .device_check_status = device_status, .submitqueue_new = queue_new, .submitqueue_close = queue_close,
   .bo_init = bo_init, .bo_init_dmabuf = bo_import, .bo_export_dmabuf = bo_export,
   .bo_map = bo_map, .bo_allow_dump = bo_allow_dump, .bo_finish = bo_finish,
   .submit_create = submit_create, .submit_finish = submit_finish,
   .submit_add_entries = submit_entries, .submit_add_bind = submit_bind,
   .queue_submit = queue_submit, .queue_wait_fence = queue_wait,
   .sparse_vma_init = sparse_init, .sparse_vma_finish = sparse_finish,
};

VkResult tu_knl_dross_load(tu_instance *instance, tu_physical_device **out) {
   dross_adreno_info info = {};
   if (dross_adreno_query(&info)) return VK_ERROR_INCOMPATIBLE_DRIVER;
   if (info.gpu_id != 630 || info.chip_id != 0x06030001 || !info.heap_bytes ||
       info.gmem_base != 0x100000 || info.gmem_bytes != 0x100000)
      return VK_ERROR_INITIALIZATION_FAILED;
   auto *dev = static_cast<tu_physical_device *>(vk_zalloc(&instance->vk.alloc,
       sizeof(tu_physical_device), 8, VK_SYSTEM_ALLOCATION_SCOPE_INSTANCE));
   if (!dev) return VK_ERROR_OUT_OF_HOST_MEMORY;
   dev->instance = instance;
   dev->local_fd = dev->master_fd = dev->kgsl_dma_fd = -1;
   dev->dev_id = { .gpu_id = info.gpu_id, .chip_id = info.chip_id };
   dev->gmem_base = info.gmem_base; dev->gmem_size = info.gmem_bytes;
   dev->va_start = info.va_start; dev->va_size = info.va_bytes;
   dev->uche_trap_base = 0x1fffffffff000ull;
   dev->ubwc_config.highest_bank_bit = 15;
   dev->ubwc_config.bank_swizzle_levels = 6;
   dev->ubwc_config.macrotile_mode = FDL_MACROTILE_4_CHANNEL;
   dev->submitqueue_priority_count = 1;
   dev->sync_types[0] = &native_sync_type;
   dev->heap.size = info.heap_bytes;
   dev->heap.flags = VK_MEMORY_HEAP_DEVICE_LOCAL_BIT;
   // Neither cached memory, sparse mappings, external handles nor preemption
   // are claimed by this finite, single-context NC owner.
   instance->knl = &native_knl;
   *out = dev;
   return VK_SUCCESS;
}
