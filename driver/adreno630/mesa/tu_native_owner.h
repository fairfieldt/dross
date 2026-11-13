/* SPDX-License-Identifier: GPL-2.0-only
 * Private in-process trusted driver boundary, not a kernel ioctl ABI.
 * Implemented by the actual Rust GMU/CP Ready owner. No installable callbacks,
 * client physical addresses, firmware IDs or caller-supplied ready flags.
 */
#ifndef TU_NATIVE_OWNER_H
#define TU_NATIVE_OWNER_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
struct dross_adreno_info {
   uint64_t chip_id, gmem_base, heap_bytes, va_start, va_bytes;
   uint32_t gpu_id, gmem_bytes;
};
struct dross_adreno_bo {
   uint64_t bytes, iova, cpu;
   uint32_t id, _reserved;
};
struct dross_adreno_ib {
   uint32_t bo, offset, words, _reserved;
};
/* All return zero only after the real owner completed the operation. */
int dross_adreno_query(struct dross_adreno_info *);
int dross_adreno_status(void);
int dross_adreno_timestamp(uint64_t *);
int dross_adreno_bo_alloc(uint64_t bytes, uint32_t readonly, struct dross_adreno_bo *);
int dross_adreno_bo_retire(uint32_t id);
/* Synchronous, one context/ring; all referenced BOs retained through a fresh
 * device-written fence. A failure quarantines the owner until finite reset. */
int dross_adreno_submit(const struct dross_adreno_ib *, uint32_t count, uint32_t *receipt);
/* Receipt is issued only after real fence completion, never merely queued. */
int dross_adreno_wait(uint32_t receipt, uint64_t timeout_ns);
uint64_t dross_adreno_now_ns(void);
#ifdef __cplusplus
}
#endif
#endif
