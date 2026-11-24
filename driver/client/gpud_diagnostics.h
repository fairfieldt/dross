/* SPDX-License-Identifier: MIT */
#ifndef GPUD_DIAGNOSTICS_H
#define GPUD_DIAGNOSTICS_H
#include <stdbool.h>
#include <stdint.h>
#include <stdatomic.h>

struct gpud_success_counter {
    _Atomic uint64_t count, total_ns, max_ns;
};

/* Only a complete, successful owner reply proves accepted work. In particular,
 * an unsuccessful nonblocking fence poll is not a completed wait. */
static inline void gpud_record_success(struct gpud_success_counter *counter, int status,
                                      bool complete_reply, uint64_t elapsed_ns)
{
    if (status != 0 || !complete_reply) return;
    atomic_fetch_add_explicit(&counter->count,1,memory_order_relaxed);
    atomic_fetch_add_explicit(&counter->total_ns,elapsed_ns,memory_order_relaxed);
    uint64_t old=atomic_load_explicit(&counter->max_ns,memory_order_relaxed);
    while (old<elapsed_ns && !atomic_compare_exchange_weak_explicit(&counter->max_ns,&old,elapsed_ns,
            memory_order_relaxed,memory_order_relaxed)) {}
}

static inline void gpud_success_snapshot(const struct gpud_success_counter *counter, uint64_t out[3])
{
    out[0]=atomic_load_explicit(&counter->count,memory_order_relaxed);
    out[1]=atomic_load_explicit(&counter->total_ns,memory_order_relaxed);
    out[2]=atomic_load_explicit(&counter->max_ns,memory_order_relaxed);
}
#endif
