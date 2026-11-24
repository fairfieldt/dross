#ifndef LADYBIRD_NATIVE_GL_H
#define LADYBIRD_NATIVE_GL_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* Context IDs are local to their creating thread. Zero denotes failure.
 * api: 0 = OpenGL core, 1 = GLES. Backend selection is made once from the
 * compositor's explicit bootstrap grants; failed hardware never becomes CPU. */
uint64_t ladybird_gl_create(uint32_t api, uint32_t major, uint32_t minor,
                           uint32_t width, uint32_t height);
int ladybird_gl_make_current(uint64_t context);
int ladybird_gl_release_current(uint64_t context);
int ladybird_gl_resize(uint64_t context, uint32_t width, uint32_t height);
/* One means success. Failed drain retains the context and GPU custody. */
int ladybird_gl_drain(uint64_t context);
int ladybird_gl_destroy(uint64_t context);
typedef void (*ladybird_gl_proc)(void);
ladybird_gl_proc ladybird_gl_get_proc_address(uint64_t context, const char *name);
int ladybird_gl_hardware(void);
/* VM fixture hook: exercise Ganesh on explicit software GL. Normal software
 * sessions retain Skia's raster backend; this never claims GPU acceleration. */
int ladybird_gl_test_ganesh(void);
int ladybird_gl_lost(uint64_t context);
const char *ladybird_gl_backend_name(void);
/* For void APIs which cannot propagate failed completion without publishing
 * uncertain resources. This never returns or relinquishes GPU ownership. */
__attribute__((noreturn)) void ladybird_gl_retain_custody(void);
#ifdef __cplusplus
}
#endif
#endif
