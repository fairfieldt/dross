/* 68040 GNU ABI libcalls used by LLVM for Atomic{I,U}64. Native longword
 * order is big endian. The target must promise 8-byte atomic alignment.
 * CAS2 is a single locked read/modify/write even across an interrupt;
 * no privilege, interrupt mask, shared lock, or kernel entry is needed.
 * Every operation is at least as strong as seq_cst on the supported q800
 * (one 68040, uncached RAM); conservatively ignore weaker order arguments.
 */
#include <stdbool.h>
#include <stdint.h>

static inline bool cas(volatile uint64_t *p, uint64_t *expected, uint64_t desired)
{
    uint32_t old_hi = *expected >> 32, old_lo = *expected;
    uint32_t new_hi = desired >> 32, new_lo = desired;
    uint8_t same;
    volatile uint32_t *hi = (volatile uint32_t *)p;
    volatile uint32_t *lo = hi + 1;
    __asm__ volatile ("cas2.l %0:%1,%3:%4,(%5):(%6)\n\tseq %2"
        : "+&d"(old_hi), "+&d"(old_lo), "=&d"(same)
        : "d"(new_hi), "d"(new_lo), "a"(hi), "a"(lo)
        : "memory", "cc");
    if (!same) *expected = ((uint64_t)old_hi << 32) | old_lo;
    return same != 0;
}

/* A successful CAS2 here rewrites the same value. All Dross atomic storage
 * linked with these helpers must be writable even for an atomic load. */
uint64_t __atomic_load_8(const volatile void *p, int order)
{
    (void)order;
    uint64_t old = 0;
    cas((volatile uint64_t *)p, &old, 0);
    return old;
}

bool q800_compare_exchange(volatile void *, void *, uint64_t, int, int)
    __asm__("__atomic_compare_exchange_8");
bool q800_compare_exchange(volatile void *p, void *expected,
                                 uint64_t desired, int success, int failure)
{
    (void)success;
    (void)failure;
    return cas(p, expected, desired);
}

#define UPDATE(name, expr)                                                        \
    uint64_t __atomic_##name##_8(volatile void *p, uint64_t arg, int order)          \
    {                                                                             \
        uint64_t old = __atomic_load_8(p, order);                                   \
        while (!cas(p, &old, (expr))) {}                                            \
        return old;                                                               \
    }
UPDATE(exchange, arg)
UPDATE(fetch_add, old + arg)
UPDATE(fetch_sub, old - arg)
UPDATE(fetch_and, old & arg)
UPDATE(fetch_or,  old | arg)
UPDATE(fetch_xor, old ^ arg)
UPDATE(fetch_nand, ~(old & arg))

void __atomic_store_8(volatile void *p, uint64_t desired, int order)
{
    (void)__atomic_exchange_8(p, desired, order);
}
