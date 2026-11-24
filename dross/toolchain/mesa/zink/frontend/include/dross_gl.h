#ifndef DROSS_GL_H
#define DROSS_GL_H
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* This context API owns offscreen Mesa drawables. It has no display-server,
 * Vulkan, filesystem, or implicit hardware-discovery dependency. GL entrypoints
 * operate on the calling thread's current context. */
struct dross_gl_context;
enum dross_gl_api {
    DROSS_GL_CORE = 0,
    DROSS_GL_ES = 1,
};

/* Explicit implementations, not a device search or a fallback preference. */
enum dross_gl_driver {
    DROSS_GL_ZINK_RADV = 1,
};

enum dross_gl_create_stage {
    DROSS_GL_CREATE_NONE = 0,
    DROSS_GL_CREATE_ARGUMENTS = 1,
    DROSS_GL_CREATE_CONTEXT_ALLOCATION = 2,
    DROSS_GL_CREATE_WINSYS = 3,
    DROSS_GL_CREATE_SCREEN = 4,
    DROSS_GL_CREATE_COLOR_ATTACHMENT = 5,
    DROSS_GL_CREATE_DEPTH_ATTACHMENT = 6,
    DROSS_GL_CREATE_STATE_TRACKER = 7,
    DROSS_GL_CREATE_MAKE_CURRENT = 8,
    DROSS_GL_CREATE_BACKEND = 9,
};

struct dross_gl_create_error {
    int32_t stage;
    int32_t error_number;
    /* Mesa's st_context_error value, or -1 outside state-tracker creation. */
    int32_t mesa_error;
};

enum dross_gl_drain_stage {
    DROSS_GL_DRAIN_NONE = 0,
    DROSS_GL_DRAIN_ARGUMENTS = 1,
    DROSS_GL_DRAIN_UNPROVEN = 2,
    DROSS_GL_DRAIN_DEVICE_LOST = 3,
    DROSS_GL_DRAIN_GRAPHICS_QUEUE = 4,
    DROSS_GL_DRAIN_SPARSE_QUEUE = 5,
    DROSS_GL_DRAIN_CONTEXT_GRAPHICS = 6,
    DROSS_GL_DRAIN_CONTEXT_SPARSE = 7,
    DROSS_GL_DRAIN_SCREEN_GRAPHICS = 8,
    DROSS_GL_DRAIN_SCREEN_SPARSE = 9,
};

struct dross_gl_drain_error {
    int32_t stage;
    int32_t error_number;
    /* An actual backend return code only for the queue stages. A lost-device
     * flag or otherwise unproven state has no original return code. */
    int32_t driver_status;
};

/* The explicitly selected software backend is for native VM tests. It is never
 * substituted for a requested hardware context. The context stays on the thread
 * that creates it. A successful create makes it current on that thread.
 * error may be NULL. Failure details are returned to the caller without logging;
 * a successful call resets a supplied error record to DROSS_GL_CREATE_NONE. */
struct dross_gl_context *dross_gl_create_software(
    enum dross_gl_api api, unsigned major, unsigned minor,
    unsigned width, unsigned height, struct dross_gl_create_error *error);
/* The process must first initialize the shared native-gpu transport with its
 * explicitly delegated connection. The connection remains process-owned; this
 * context neither discovers another device nor closes that transport. A build
 * without this driver returns ENOTSUP at DROSS_GL_CREATE_BACKEND. */
struct dross_gl_context *dross_gl_create_hardware(
    enum dross_gl_driver driver, enum dross_gl_api api, unsigned major, unsigned minor,
    unsigned width, unsigned height, struct dross_gl_create_error *error);
int dross_gl_make_current(struct dross_gl_context *context);
int dross_gl_release_current(struct dross_gl_context *context);
/* Finish this context's actual submissions and check the hardware queues. A
 * failure leaves all ownership intact and must retain process GPU custody.
 * error may be NULL. This does not make another context current. */
int dross_gl_drain(struct dross_gl_context *context, struct dross_gl_drain_error *error);
/* Resize allocates replacement attachments before changing dimensions. A normal
 * failure leaves the old dimensions/resources intact. Resize and make-current
 * return -1 if a failed rollback has lost the context. Hardware destruction
 * still requires a proven drain before it can release the resources. */
int dross_gl_resize(struct dross_gl_context *context, unsigned width, unsigned height);
/* Hardware destruction first checks drain. -1 leaves the context/resources
 * live; dross_gl_drain retrieves that retained failure. A later driver failure
 * during deletion retains the process in custody instead of returning success. */
int dross_gl_destroy(struct dross_gl_context *context);
typedef void (*dross_gl_proc)(void);
dross_gl_proc dross_gl_get_proc_address(const char *name);

#ifdef __cplusplus
}
#endif
#endif
