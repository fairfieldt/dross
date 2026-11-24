/* Private implementation of an explicitly selected native Gallium backend.
 * Vulkan stays behind the shared GL API; no ICD path or dynamic loader exists. */
#include "zink-radv.h"
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <stdlib.h>
#include "pipe/p_screen.h"
#include "zink/zink_public.h"

/* One delegated device per process. A screen is shared by independent GL
 * contexts, as Gallium expects; GL objects are not implicitly shared. Zink's
 * process settings must not be reinitialized while its workers still run. */
static pthread_mutex_t screen_mutex = PTHREAD_MUTEX_INITIALIZER;
static struct pipe_screen *shared_screen;
static unsigned screen_users;
static enum { SCREEN_EMPTY, SCREEN_CREATING, SCREEN_LIVE, SCREEN_DESTROYING } screen_state;

static void lock_screen(void)
{
    if (pthread_mutex_lock(&screen_mutex))
        abort();
}

static void unlock_screen(void)
{
    if (pthread_mutex_unlock(&screen_mutex))
        abort();
}

static struct dross_gl_drain_error drain_error(enum zink_native_drain_stage stage, int32_t status)
{
    struct dross_gl_drain_error error = { .error_number = EIO };
    switch (stage) {
    case ZINK_NATIVE_DRAIN_DEVICE_LOST: error.stage = DROSS_GL_DRAIN_DEVICE_LOST; break;
    case ZINK_NATIVE_DRAIN_GRAPHICS_QUEUE: error.stage = DROSS_GL_DRAIN_GRAPHICS_QUEUE; break;
    case ZINK_NATIVE_DRAIN_SPARSE_QUEUE: error.stage = DROSS_GL_DRAIN_SPARSE_QUEUE; break;
    case ZINK_NATIVE_DRAIN_CONTEXT_GRAPHICS: error.stage = DROSS_GL_DRAIN_CONTEXT_GRAPHICS; break;
    case ZINK_NATIVE_DRAIN_CONTEXT_SPARSE: error.stage = DROSS_GL_DRAIN_CONTEXT_SPARSE; break;
    case ZINK_NATIVE_DRAIN_SCREEN_GRAPHICS: error.stage = DROSS_GL_DRAIN_SCREEN_GRAPHICS; break;
    case ZINK_NATIVE_DRAIN_SCREEN_SPARSE: error.stage = DROSS_GL_DRAIN_SCREEN_SPARSE; break;
    default: error.stage = DROSS_GL_DRAIN_UNPROVEN; break;
    }
    if (error.stage >= DROSS_GL_DRAIN_GRAPHICS_QUEUE)
        error.driver_status = status;
    return error;
}

int dross_gl_zink_radv_drain(struct pipe_screen *screen, struct dross_gl_drain_error *error)
{
    struct zink_native_drain_error native;
    if (zink_native_drain(screen, &native)) {
        *error = (struct dross_gl_drain_error) {0};
        return 1;
    }
    *error = drain_error(native.stage, native.driver_status);
    return 0;
}

void dross_zink_drain_failed(enum zink_native_drain_stage stage, int32_t status)
{
    struct dross_gl_drain_error error = drain_error(stage, status);
    dross_gl_retain_gpu_custody(&error);
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
radv_GetInstanceProcAddr(VkInstance instance, const char *name);
VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
vk_common_GetDeviceProcAddr(VkDevice device, const char *name);

PFN_vkGetInstanceProcAddr dross_zink_instance_proc_addr(void)
{
    return radv_GetInstanceProcAddr;
}

PFN_vkGetDeviceProcAddr dross_zink_device_proc_addr(void)
{
    /* RADV installs Mesa's common implementation in its device dispatch
     * table. It applies the real device's API/extension checks; RADV has no
     * separate GetDeviceProcAddr definition behind its weak entrypoint. */
    return vk_common_GetDeviceProcAddr;
}

struct pipe_screen *dross_gl_zink_radv_screen(void)
{
    lock_screen();
    if (screen_state == SCREEN_LIVE) {
        if (screen_users == UINT_MAX) {
            unlock_screen();
            errno = EOVERFLOW;
            return NULL;
        }
        screen_users++;
        struct pipe_screen *screen = shared_screen;
        unlock_screen();
        return screen;
    }
    if (screen_state != SCREEN_EMPTY) {
        unlock_screen();
        errno = EBUSY;
        return NULL;
    }
    screen_state = SCREEN_CREATING;
    unlock_screen();
    /* Offscreen resources are read back and presented by the native window
     * client. They do not import a display-server fd or require DRM WSI. */
    struct pipe_screen *screen = zink_create_screen(NULL, NULL);
    lock_screen();
    shared_screen = screen;
    screen_users = screen ? 1 : 0;
    screen_state = screen ? SCREEN_LIVE : SCREEN_EMPTY;
    unlock_screen();
    return screen;
}

void dross_gl_zink_radv_screen_release(struct pipe_screen *screen)
{
    lock_screen();
    if (screen_state != SCREEN_LIVE || screen != shared_screen || !screen_users)
        abort();
    if (--screen_users) {
        unlock_screen();
        return;
    }
    shared_screen = NULL;
    screen_state = SCREEN_DESTROYING;
    unlock_screen();
    /* Zink waits its queues and joins shader/flush workers before freeing the
     * screen/device. Never hold our mutex across those driver waits. Until that
     * completes, another constructor fails EBUSY without reconnecting. */
    screen->destroy(screen);
    lock_screen();
    screen_state = SCREEN_EMPTY;
    unlock_screen();
}
