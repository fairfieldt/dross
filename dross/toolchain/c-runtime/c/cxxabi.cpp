#include <stdint.h>
#include <stdlib.h>
extern "C" int dross_c_park_u32(const uint32_t *, uint32_t);
extern "C" void dross_c_wake_u32(const uint32_t *);
extern "C" {
void *__dso_handle = nullptr;
void __cxa_pure_virtual() { abort(); }
void __cxa_deleted_virtual() { abort(); }
int __cxa_guard_acquire(uint64_t *guard) {
  for (;;) {
    uint64_t value = __atomic_load_n(guard, __ATOMIC_ACQUIRE);
    if (value & 1)
      return 0;
    if (value == 0) {
      uint64_t expected = 0;
      if (__atomic_compare_exchange_n(guard, &expected, 256, 0,
                                      __ATOMIC_ACQUIRE, __ATOMIC_RELAXED))
        return 1;
      continue;
    }
    dross_c_park_u32((uint32_t *)guard, 256);
  }
}
void __cxa_guard_release(uint64_t *guard) {
  __atomic_store_n(guard, 1, __ATOMIC_RELEASE);
  dross_c_wake_u32((uint32_t *)guard);
}
void __cxa_guard_abort(uint64_t *guard) {
  __atomic_store_n(guard, 0, __ATOMIC_RELEASE);
  dross_c_wake_u32((uint32_t *)guard);
}
}
