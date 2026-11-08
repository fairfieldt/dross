// MicroPython on Oscar: the language and a useful part of its library. Files and time come through module `oscar`.
#include <stdint.h>

// A freestanding compiler's limits.h doesn't have this one.
#define SSIZE_MAX INTPTR_MAX

#define MICROPY_CONFIG_ROM_LEVEL (MICROPY_CONFIG_ROM_LEVEL_EXTRA_FEATURES)

#define MICROPY_ENABLE_COMPILER (1)
#define MICROPY_ENABLE_GC (1)
#define MICROPY_HELPER_REPL (1)
#define MICROPY_REPL_AUTO_INDENT (1)
#define MICROPY_READER_POSIX (0)
#define MICROPY_READER_VFS (0)
#define MICROPY_ENABLE_EXTERNAL_IMPORT (1)
#define MICROPY_PY_BUILTINS_FLOAT (1)
#define MICROPY_FLOAT_IMPL (MICROPY_FLOAT_IMPL_DOUBLE)
#define MICROPY_LONGINT_IMPL (MICROPY_LONGINT_IMPL_MPZ)
#define MICROPY_ERROR_REPORTING (MICROPY_ERROR_REPORTING_DETAILED)
#define MICROPY_PY_SYS_STDFILES (1)
#define MICROPY_PY_SYS_EXIT (1)
#define MICROPY_KBD_EXCEPTION (1)
#define MICROPY_STACK_CHECK (1)
#define MICROPY_ALLOC_PATH_MAX (256)
#define MICROPY_EMIT_X64 (0)
#define MICROPY_PY_MICROPYTHON_MEM_INFO (1)
#define MICROPY_USE_INTERNAL_ERRNO (1)
#define MICROPY_HAL_HAS_VT100 (1)
#define MICROPY_PYEXEC_ENABLE_EXIT_CODE_HANDLING (1)

// What needs a platform this port doesn't have, or a library left out of the source list.
#define MICROPY_PY_TIME (0)
#define MICROPY_PY_OS (0)
#define MICROPY_PY_MACHINE (0)
#define MICROPY_PY_SELECT (0)
#define MICROPY_PY_THREAD (0)
#define MICROPY_PY_DEFLATE (0)
#define MICROPY_PY_VFS (0)
#define MICROPY_VFS (0)
#define MICROPY_PY_RANDOM (0)
#define MICROPY_PY_HASHLIB (0)
#define MICROPY_PY_CRYPTOLIB (0)
#define MICROPY_PY_SSL (0)
#define MICROPY_PY_NETWORK (0)
#define MICROPY_PY_SOCKET (0)
#define MICROPY_PY_ASYNCIO (0)
#define MICROPY_PY_BLUETOOTH (0)
#define MICROPY_PY_WEBSOCKET (0)
#define MICROPY_PY_FRAMEBUF (0)
#define MICROPY_PY_BTREE (0)
#define MICROPY_PY_LWIP (0)
#define MICROPY_PERSISTENT_CODE_LOAD (0)
#define MICROPY_MODULE_FROZEN_MPY (0)
#define MICROPY_MODULE_FROZEN_STR (0)

#define MP_STATE_PORT MP_STATE_VM
#define MICROPY_HW_BOARD_NAME "Oscar"
#if defined(__aarch64__)
#define MICROPY_HW_MCU_NAME "aarch64"
#elif defined(__riscv) && __riscv_xlen == 64
#define MICROPY_HW_MCU_NAME "riscv64"
#elif defined(__x86_64__)
#define MICROPY_HW_MCU_NAME "x86-64"
#else
#error Unsupported MicroPython target
#endif
#define MICROPY_PY_SYS_PLATFORM "oscar"

#define MICROPY_MAKE_POINTER_CALLABLE(p) ((void *)((mp_uint_t)(p)))
typedef long mp_off_t;

#define MICROPY_PORT_ROOT_POINTERS
#include <alloca.h>
