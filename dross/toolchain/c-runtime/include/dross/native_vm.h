#ifndef DROSS_NATIVE_VM_H
#define DROSS_NATIVE_VM_H
#include <stddef.h>
#include <stdint.h>
#define DROSS_VM_READ 1u
#define DROSS_VM_WRITE 2u
#define DROSS_VM_EXECUTE 4u
#define DROSS_VM_PAGE_SIZE 4096u
#ifdef __cplusplus
extern "C" {
#endif
/* Page-aligned, nonzero lengths. A non-null hint is exact and never replaces
 * another mapping. Reservations consume VA, without allocating data pages. */
void *dross_vm_reserve(void *hint, size_t length);
/* Native user VA ceiling, exclusive; query this instead of probing mappings. */
uint64_t dross_vm_address_limit(void);
/* Commit/protect preserve contents; decommit discards them and retains the VA.
 * Decommit accepts only native anonymous reservations. Recommit reads zeroes.
 * Simultaneous WRITE|EXECUTE is rejected; RW <-> RX transitions are supported.
 * All int operations return 0 on success, -1 with errno on failure. */
int dross_vm_commit(void *, size_t, unsigned protection);
int dross_vm_protect(void *, size_t, unsigned protection);
int dross_vm_decommit(void *, size_t);
/* Release supports page-aligned subranges, including alignment prefix/suffix. */
int dross_vm_release(void *, size_t);
/* Publish a byte range that is already mapped executable in this process.
 * No permission change or writable/executable alias is introduced. Empty ranges
 * are a no-op; nonempty ranges must be entirely mapped executable and in bounds. */
int dross_vm_sync_instruction_cache(const void *, size_t);
/* Wait for real execution-context synchronization on every online CPU. Bounded
 * by the native barrier deadline; failure is reported, never treated as a flush. */
int dross_vm_sync_execution(void);
/* Exact registered current native main/worker bounds, excluding guards.
 * The high address is exclusive. Raw caller-owned stacks may be unsupported. */
int dross_thread_stack_bounds(void **low, void **high);
/* Fill the entire output from the kernel CSPRNG or fail, clearing the output.
 * No clock seed, pathname or platform entropy fallback is used. */
int dross_random_bytes(void *, size_t);
#ifdef __cplusplus
}
#endif
#endif
