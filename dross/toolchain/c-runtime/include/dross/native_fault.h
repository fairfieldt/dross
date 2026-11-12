#ifndef DROSS_NATIVE_FAULT_H
#define DROSS_NATIVE_FAULT_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

enum dross_fault_kind {
    DROSS_FAULT_MEMORY = 1,
    DROSS_FAULT_ILLEGAL_INSTRUCTION = 2,
};
struct dross_fault_context {
    uint64_t pc;
    uint64_t fp;
    uint64_t sp;
    uint64_t lr;
};
/* Invoked on a dedicated native handler thread while the faulting thread is
 * stopped. Return 1 only for a recognized trap, 0 otherwise. Only pc may be
 * changed; the target frame's memory may be updated according to engine rules.
 * Handler/userdata must remain valid until successful unregister. */
typedef int (*dross_fault_handler)(uint32_t kind, uint64_t fault_address,
                                  struct dross_fault_context *, void *userdata);
/* Requires an explicitly installed native dispatch endpoint. With no route,
 * registration fails with ENODEV; it never substitutes a POSIX signal handler.
 * Return 0 on success, -1 with errno on failure. Matching registrations are
 * counted; the final unregister waits boundedly for an active callback. */
int dross_native_fault_register(dross_fault_handler handler, void *userdata);
int dross_native_fault_unregister(dross_fault_handler handler, void *userdata);

#ifdef __cplusplus
}
#endif
#endif

/* A callback runs on the dedicated handler thread, not on the stopped thread.
 * It must not wait for locks/resources that the stopped thread can own, and it
 * must recover explicit stopped-thread state rather than using handler TLS.
 * This interface does not establish general asynchronous signal safety.
 * Nested faults on the handler are bounded by the external supervisor deadline;
 * there is no recursive callback recovery guarantee. */
