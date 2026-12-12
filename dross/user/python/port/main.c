// MicroPython's start and platform for Oscar. The Rust program gives it a heap and the functions in oscar.h.
#include <math.h>
#include <string.h>

#include "py/builtin.h"
#include "py/compile.h"
#include "py/gc.h"
#include "py/lexer.h"
#include "py/mperrno.h"
#include "py/mphal.h"
#include "py/runtime.h"
#include "py/stackctrl.h"
#include "shared/readline/readline.h"
#include "shared/runtime/gchelper.h"
#include "shared/runtime/pyexec.h"

#include "oscar.h"

// Below the 1 MiB main stack, room for what the interpreter's check leaves to C and a signal of its own.
#define STACK_LIMIT (896 * 1024)

#if MICROPY_GC_SPLIT_HEAP_AUTO
size_t gc_get_max_new_split(void) {
    return oscar_heap_room();
}
#endif

#if defined(__i386__)
// The x87 rounds each result to a 64-bit significand, and a double rounded twice (there, then to 53 bits when it is
// stored) is now and then a different double, which breaks the libm below: it is written for every result rounded once
// to its type, as SSE2 does it (build.py has clang assume so). Rounding to 53 bits in the x87 makes it so. The exponent
// keeps the x87's range, so only a result too large or too small for a double can still differ from SSE2's.
static void x87_round_to_double(void) {
    uint16_t control;
    __asm__ volatile("fnstcw %0" : "=m"(control));
    control = (control & ~0x300) | 0x200;
    __asm__ volatile("fldcw %0" : : "m"(control));
}
#endif

void gc_collect(void) {
    gc_collect_start();
    gc_helper_collect_regs_and_stack();
    gc_collect_end();
}

// Runs the file, or the prompt until Ctrl-D. Returns the program's exit code.
int oscar_python_main(char *heap, size_t heap_bytes, const char *script) {
    #if defined(__i386__)
    x87_round_to_double();
    #endif
    mp_stack_ctrl_init();
    mp_stack_set_limit(STACK_LIMIT);
    gc_init(heap, heap + heap_bytes);
    mp_init();
    readline_init0();
    int code = 0;
    if (script != NULL) {
        code = pyexec_file(script) & 0xff;
    } else {
        for (;;) {
            if (pyexec_mode_kind == PYEXEC_MODE_RAW_REPL) {
                if (pyexec_raw_repl() != 0) {
                    break;
                }
            } else if (pyexec_friendly_repl() != 0) {
                break;
            }
        }
    }
    gc_sweep_all();
    mp_deinit();
    return code;
}

mp_uint_t mp_hal_stdout_tx_strn(const char *text, size_t length) {
    oscar_console_write(text, length);
    return length;
}

int mp_hal_stdin_rx_chr(void) {
    return oscar_console_read();
}

uintptr_t mp_hal_stdio_poll(uintptr_t flags) {
    return 0;
}

void mp_hal_delay_ms(mp_uint_t ms) {
    oscar_sleep_ms(ms);
}

void mp_hal_delay_us(mp_uint_t us) {
    oscar_sleep_ms(us / 1000 + 1);
}

void mp_hal_set_interrupt_char(char c) {
    (void)c;
}

mp_import_stat_t mp_import_stat(const char *path) {
    switch (oscar_file_kind(path)) {
        case 1:
            return MP_IMPORT_STAT_FILE;
        case 2:
            return MP_IMPORT_STAT_DIR;
        default:
            return MP_IMPORT_STAT_NO_EXIST;
    }
}

mp_lexer_t *mp_lexer_new_from_file(qstr filename) {
    size_t length = 0;
    int error = 0;
    const char *path = qstr_str(filename);
    char *text = oscar_read_all(path, &length, &error);
    if (text == NULL) {
        mp_raise_OSError(MP_ENOENT);
    }
    vstr_t copy;
    vstr_init(&copy, length + 1);
    vstr_add_strn(&copy, text, length);
    oscar_free_all(text, length);
    return mp_lexer_new_from_str_len(filename, copy.buf, copy.len, copy.alloc);
}

mp_obj_t mp_builtin_open(size_t n_args, const mp_obj_t *args, mp_map_t *kwargs) {
    mp_raise_msg(&mp_type_OSError, MP_ERROR_TEXT("use oscar.read and oscar.write"));
}
MP_DEFINE_CONST_FUN_OBJ_KW(mp_builtin_open_obj, 1, mp_builtin_open);

void nlr_jump_fail(void *value) {
    oscar_fatal("uncaught exception with no handler");
}

void __fatal_error(const char *message) {
    oscar_fatal(message);
}

#ifndef NDEBUG
void __assert_func(const char *file, int line, const char *function, const char *expression) {
    oscar_fatal(expression);
}
#endif

// lib/libm_dbl doesn't have these.
double nan(const char *tag) {
    (void)tag;
    return __builtin_nan("");
}
double log2(double x) {
    return log(x) / 0.69314718055994530942;
}
