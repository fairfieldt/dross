#include <dross/native_vm.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#define CHECK(test) do { if (!(test)) return __LINE__; } while (0)

static void *stack_worker(void *argument) {
  void *low = NULL, *high = NULL;
  uintptr_t marker = (uintptr_t)&low;
  size_t expected = (size_t)(uintptr_t)argument;
  if (dross_thread_stack_bounds(&low, &high) ||
      (uintptr_t)high - (uintptr_t)low != expected ||
      marker < (uintptr_t)low || marker >= (uintptr_t)high)
    return (void *)(uintptr_t)1;
  return NULL;
}

int dross_c_native_vm_check(void) {
  CHECK(dross_vm_address_limit() > 65536);
  void *low = NULL, *high = NULL;
  uintptr_t marker = (uintptr_t)&low;
  CHECK(dross_thread_stack_bounds(&low, &high) == 0);
  CHECK(marker >= (uintptr_t)low && marker < (uintptr_t)high);
  CHECK((uintptr_t)high <= dross_vm_address_limit());
  CHECK(dross_thread_stack_bounds(NULL, &high) == -1);

  pthread_attr_t attributes;
  pthread_t worker;
  void *result = NULL;
  const size_t stack = 513 * DROSS_VM_PAGE_SIZE;
  CHECK(pthread_attr_init(&attributes) == 0);
  CHECK(pthread_attr_setstacksize(&attributes, stack) == 0);
  CHECK(pthread_create(&worker, &attributes, stack_worker, (void *)(uintptr_t)stack) == 0);
  CHECK(pthread_attr_destroy(&attributes) == 0);
  CHECK(pthread_join(worker, &result) == 0 && result == NULL);

  /* Cross the kernel's 64KiB entropy request boundary twice. */
  const size_t bytes = 2 * 65536 + 17;
  unsigned char *entropy = malloc(bytes);
  CHECK(entropy != NULL);
  /* Pass fresh, uninitialized C storage across the native Rust FFI. */
  CHECK(dross_random_bytes(entropy, bytes) == 0);
  CHECK(memcmp(entropy, entropy + 65536, 65536) != 0);
  unsigned combined = 0;
  for (size_t i = 0; i < bytes; ++i) combined |= entropy[i];
  CHECK(combined != 0);
  free(entropy);
  CHECK(dross_random_bytes(NULL, 0) == 0);
  CHECK(dross_random_bytes(NULL, 1) == -1);

  const size_t page = DROSS_VM_PAGE_SIZE;
  unsigned char *range = dross_vm_reserve(NULL, 6 * page);
  CHECK(range != NULL);
  CHECK(dross_vm_commit(range, 6 * page, DROSS_VM_READ | DROSS_VM_WRITE) == 0);
  memset(range, 0x5a, 6 * page);
  CHECK(dross_vm_protect(range + page, 2 * page, DROSS_VM_READ) == 0);
  CHECK(range[page] == 0x5a && range[3 * page - 1] == 0x5a);
  CHECK(dross_vm_protect(range + page, 2 * page, DROSS_VM_READ | DROSS_VM_WRITE) == 0);
  CHECK(dross_vm_protect(range, page, DROSS_VM_READ | DROSS_VM_WRITE | DROSS_VM_EXECUTE) == -1);
  CHECK(dross_vm_decommit(range + page, 2 * page) == 0);
  CHECK(dross_vm_reserve(range + page, 2 * page) == NULL);
  CHECK(dross_vm_commit(range + page, 2 * page, DROSS_VM_READ | DROSS_VM_WRITE) == 0);
  for (size_t i = page; i < 3 * page; ++i) CHECK(range[i] == 0);
  CHECK(range[0] == 0x5a && range[3 * page] == 0x5a);
  CHECK(dross_vm_release(range + 4 * page, page) == 0);
  CHECK(dross_vm_reserve(range + 4 * page, page) == range + 4 * page);
  CHECK(dross_vm_commit(range + 4 * page, page, DROSS_VM_READ | DROSS_VM_WRITE) == 0);
  CHECK(range[4 * page] == 0 && range[5 * page] == 0x5a);
  CHECK(dross_vm_decommit(range + 1, page) == -1);
  CHECK(dross_vm_commit(range, 0, DROSS_VM_READ) == -1);
  CHECK(dross_vm_release(range, 6 * page) == 0);
  return 0;
}
