/* Native offscreen Gallium frontend. Mesa owns GL, GLSL and rasterization;
 * this file supplies context, drawable and resource lifetime integration. */
#include "dross_gl.h"
#include <errno.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdlib.h>

#include "frontend/api.h"
#include "frontend/sw_winsys.h"
#include "pipe/p_context.h"
#include "pipe/p_screen.h"
#include "pipe/p_state.h"
#include "softpipe/sp_public.h"
#include "null/null_sw_winsys.h"
#include "state_tracker/st_context.h"
#include "state_tracker/st_cb_flush.h"
#include "main/glthread.h"
#include "glapi/glapi/glapi.h"
#include "util/u_atomic.h"
#include "util/u_inlines.h"
#ifdef DROSS_GL_ZINK_RADV_ENABLED
#include "zink-radv.h"
#endif

struct dross_gl_context {
    struct pipe_frontend_drawable drawable;
    struct pipe_frontend_screen frontend;
    struct st_context *st;
    struct sw_winsys *software_winsys;
    enum dross_gl_driver driver;
    struct st_visual visual;
    struct pipe_resource *attachments[ST_ATTACHMENT_COUNT];
    pthread_t owner;
    unsigned width, height;
    bool lost;
    struct dross_gl_drain_error drain_error;
};

/* Private typed destruction interface used by the Rust owner. */
int dross_gl_destroy_checked(struct dross_gl_context *context,
                            struct dross_gl_drain_error *error);

static bool valid_size(unsigned width, unsigned height)
{
    return width && height && width <= 16384 && height <= 16384 &&
           (uint64_t)width * height <= (16u << 20);
}

static bool owned(const struct dross_gl_context *context)
{
    return context && pthread_equal(context->owner, pthread_self());
}

static struct dross_gl_context *create_failed(struct dross_gl_context *context,
    struct dross_gl_create_error *error, enum dross_gl_create_stage stage,
    int mesa_error)
{
    int saved_errno = errno;
    if (error) {
        *error = (struct dross_gl_create_error) {
            .stage = stage,
            .error_number = saved_errno,
            .mesa_error = mesa_error,
        };
    }
    if (context) {
        struct dross_gl_drain_error drain_error;
        if (dross_gl_destroy_checked(context, &drain_error) < 0) {
#ifdef DROSS_GL_ZINK_RADV_ENABLED
            dross_gl_retain_gpu_custody(&drain_error);
#endif
        }
    }
    errno = saved_errno;
    return NULL;
}

static int get_param(struct pipe_frontend_screen *screen, enum st_manager_param param)
{
    (void)screen;
    (void)param;
    return 0;
}

static bool flush_front(struct st_context *st, struct pipe_frontend_drawable *drawable,
                        enum st_attachment_type attachment)
{
    (void)st;
    (void)drawable;
    (void)attachment;
    /* The drawable is offscreen. Its contents remain in the resource for GL
     * readback; a consumer presents completed pixels through its window API. */
    return true;
}

static struct pipe_resource *create_attachment(struct dross_gl_context *context,
    enum st_attachment_type attachment, unsigned width, unsigned height)
{
    bool depth = attachment == ST_ATTACHMENT_DEPTH_STENCIL;
    struct pipe_resource resource = {
        .target = PIPE_TEXTURE_2D,
        .format = depth ? context->visual.depth_stencil_format : context->visual.color_format,
        .width0 = width,
        .height0 = height,
        .depth0 = 1,
        .array_size = 1,
        .bind = depth ? PIPE_BIND_DEPTH_STENCIL : PIPE_BIND_RENDER_TARGET | PIPE_BIND_SAMPLER_VIEW,
    };
    return context->frontend.screen->resource_create(context->frontend.screen, &resource);
}

static bool validate(struct st_context *st, struct pipe_frontend_drawable *drawable,
                     const enum st_attachment_type *attachments, unsigned count,
                     struct pipe_resource **out, struct pipe_resource **resolve)
{
    (void)st;
    struct dross_gl_context *context = (struct dross_gl_context *)drawable;
    if (resolve)
        *resolve = NULL;
    for (unsigned i = 0; i < count; i++) {
        enum st_attachment_type attachment = attachments[i];
        if (attachment != ST_ATTACHMENT_FRONT_LEFT && attachment != ST_ATTACHMENT_DEPTH_STENCIL)
            return false;
        if (!context->attachments[attachment]) {
            context->attachments[attachment] = create_attachment(
                context, attachment, context->width, context->height);
            if (!context->attachments[attachment])
                return false;
        }
    }
    for (unsigned i = 0; i < count; i++)
        pipe_resource_reference(&out[i], context->attachments[attachments[i]]);
    return true;
}

static struct dross_gl_context *create_context(enum dross_gl_driver driver, enum dross_gl_api api,
    unsigned major, unsigned minor, unsigned width, unsigned height,
    struct dross_gl_create_error *error)
{
    if (error)
        *error = (struct dross_gl_create_error) { .mesa_error = -1 };
    if (!valid_size(width, height) || major > 4 || minor > 9 ||
        (api != DROSS_GL_CORE && api != DROSS_GL_ES)) {
        errno = EINVAL;
        return create_failed(NULL, error, DROSS_GL_CREATE_ARGUMENTS, -1);
    }
    errno = 0;
    struct dross_gl_context *context = calloc(1, sizeof(*context));
    if (!context)
        return create_failed(NULL, error, DROSS_GL_CREATE_CONTEXT_ALLOCATION, -1);
    context->owner = pthread_self();
    context->driver = driver;
    context->width = width;
    context->height = height;
    if (driver == 0) {
        context->software_winsys = null_sw_create();
        if (!context->software_winsys)
            return create_failed(context, error, DROSS_GL_CREATE_WINSYS, -1);
        context->frontend.screen = softpipe_create_screen(context->software_winsys);
    } else {
#ifdef DROSS_GL_ZINK_RADV_ENABLED
        context->frontend.screen = dross_gl_zink_radv_screen();
#else
        errno = ENOTSUP;
        return create_failed(context, error, DROSS_GL_CREATE_BACKEND, -1);
#endif
    }
    if (!context->frontend.screen)
        return create_failed(context, error, DROSS_GL_CREATE_SCREEN, -1);
    context->frontend.get_param = get_param;
    context->visual = (struct st_visual) {
        .buffer_mask = ST_ATTACHMENT_FRONT_LEFT_MASK | ST_ATTACHMENT_DEPTH_STENCIL_MASK,
        .color_format = PIPE_FORMAT_R8G8B8A8_UNORM,
        .depth_stencil_format = PIPE_FORMAT_Z24_UNORM_S8_UINT,
    };
    context->attachments[ST_ATTACHMENT_FRONT_LEFT] = create_attachment(
        context, ST_ATTACHMENT_FRONT_LEFT, width, height);
    context->attachments[ST_ATTACHMENT_DEPTH_STENCIL] = create_attachment(
        context, ST_ATTACHMENT_DEPTH_STENCIL, width, height);
    if (!context->attachments[ST_ATTACHMENT_FRONT_LEFT] ||
        !context->attachments[ST_ATTACHMENT_DEPTH_STENCIL]) {
        return create_failed(context, error,
            !context->attachments[ST_ATTACHMENT_FRONT_LEFT] ?
                DROSS_GL_CREATE_COLOR_ATTACHMENT : DROSS_GL_CREATE_DEPTH_ATTACHMENT,
            -1);
    }
    context->drawable = (struct pipe_frontend_drawable) {
        .stamp = 1,
        .ID = 1,
        .fscreen = &context->frontend,
        .visual = &context->visual,
        .validate = validate,
        .flush_front = flush_front,
    };
    struct st_context_attribs attributes = {
        .profile = api == DROSS_GL_CORE ? API_OPENGL_CORE : API_OPENGLES2,
        .major = major,
        .minor = minor,
        .visual = context->visual,
    };
    enum st_context_error mesa_error = ST_CONTEXT_SUCCESS;
    errno = 0;
    context->st = st_api_create_context(&context->frontend, &attributes, &mesa_error, NULL);
    if (!context->st)
        return create_failed(context, error, DROSS_GL_CREATE_STATE_TRACKER, mesa_error);
    errno = 0;
    if (!st_api_make_current(context->st, &context->drawable, &context->drawable))
        return create_failed(context, error, DROSS_GL_CREATE_MAKE_CURRENT, -1);
    return context;
}

struct dross_gl_context *dross_gl_create_software(enum dross_gl_api api,
    unsigned major, unsigned minor, unsigned width, unsigned height,
    struct dross_gl_create_error *error)
{
    return create_context(0, api, major, minor, width, height, error);
}

struct dross_gl_context *dross_gl_create_hardware(enum dross_gl_driver driver,
    enum dross_gl_api api, unsigned major, unsigned minor,
    unsigned width, unsigned height, struct dross_gl_create_error *error)
{
    if (driver != DROSS_GL_ZINK_RADV) {
        errno = EINVAL;
        return create_failed(NULL, error, DROSS_GL_CREATE_ARGUMENTS, -1);
    }
    return create_context(driver, api, major, minor, width, height, error);
}

int dross_gl_make_current(struct dross_gl_context *context)
{
    if (!owned(context))
        return 0;
    if (context->lost)
        return -1;
    return st_api_make_current(context->st, &context->drawable, &context->drawable);
}

int dross_gl_release_current(struct dross_gl_context *context)
{
    return owned(context) && st_api_get_current() == context->st &&
           st_api_make_current(NULL, NULL, NULL);
}

int dross_gl_resize(struct dross_gl_context *context, unsigned width, unsigned height)
{
    if (!owned(context) || !valid_size(width, height))
        return 0;
    if (context->lost)
        return -1;
    if (context->width == width && context->height == height)
        return 1;
    struct pipe_resource *replacement[ST_ATTACHMENT_COUNT] = {0};
    replacement[ST_ATTACHMENT_FRONT_LEFT] = create_attachment(
        context, ST_ATTACHMENT_FRONT_LEFT, width, height);
    replacement[ST_ATTACHMENT_DEPTH_STENCIL] = create_attachment(
        context, ST_ATTACHMENT_DEPTH_STENCIL, width, height);
    if (!replacement[ST_ATTACHMENT_FRONT_LEFT] || !replacement[ST_ATTACHMENT_DEPTH_STENCIL]) {
        for (unsigned i = 0; i < ST_ATTACHMENT_COUNT; i++)
            pipe_resource_reference(&replacement[i], NULL);
        return 0;
    }
    struct pipe_resource *old[ST_ATTACHMENT_COUNT];
    unsigned old_width = context->width, old_height = context->height;
    for (unsigned i = 0; i < ST_ATTACHMENT_COUNT; i++) {
        old[i] = context->attachments[i];
        context->attachments[i] = replacement[i];
    }
    context->width = width;
    context->height = height;
    p_atomic_inc(&context->drawable.stamp);
    if (st_api_get_current() == context->st && !dross_gl_make_current(context)) {
        for (unsigned i = 0; i < ST_ATTACHMENT_COUNT; i++)
            context->attachments[i] = old[i];
        context->width = old_width;
        context->height = old_height;
        p_atomic_inc(&context->drawable.stamp);
        if (!st_api_make_current(context->st, &context->drawable, &context->drawable))
            context->lost = true;
        for (unsigned i = 0; i < ST_ATTACHMENT_COUNT; i++)
            pipe_resource_reference(&replacement[i], NULL);
        return context->lost ? -1 : 0;
    }
    for (unsigned i = 0; i < ST_ATTACHMENT_COUNT; i++)
        pipe_resource_reference(&old[i], NULL);
    return 1;
}

int dross_gl_drain(struct dross_gl_context *context, struct dross_gl_drain_error *error)
{
    struct dross_gl_drain_error failure = {0};
    if (!owned(context)) {
        failure.stage = DROSS_GL_DRAIN_ARGUMENTS;
        failure.error_number = EPERM;
        if (error)
            *error = failure;
        return 0;
    }
    if (context->drain_error.stage) {
        if (error)
            *error = context->drain_error;
        return 0;
    }
    if (context->st) {
        _mesa_glthread_finish(context->st->ctx);
        /* No ASYNC/DEFERRED flags: threaded-context first synchronizes its
         * command queue, then executes the real driver's flush before return. */
        st_flush(context->st, NULL, PIPE_FLUSH_HINT_FINISH);
    }
#ifdef DROSS_GL_ZINK_RADV_ENABLED
    if (context->driver == DROSS_GL_ZINK_RADV && context->frontend.screen &&
        !dross_gl_zink_radv_drain(context->frontend.screen, &failure)) {
        context->drain_error = failure;
        context->lost = true;
        if (error)
            *error = failure;
        return 0;
    }
#endif
    if (error)
        *error = failure;
    return 1;
}

int dross_gl_destroy_checked(struct dross_gl_context *context, struct dross_gl_drain_error *error)
{
    if (!owned(context))
        return dross_gl_drain(context, error);
#ifdef DROSS_GL_ZINK_RADV_ENABLED
    if (context->driver == DROSS_GL_ZINK_RADV && !dross_gl_drain(context, error))
        return -1;
#endif
    if (error)
        *error = (struct dross_gl_drain_error) {0};
    if (context->st) {
        if (st_api_get_current() == context->st)
            st_api_make_current(NULL, NULL, NULL);
        st_api_destroy_drawable(&context->drawable);
        st_destroy_context(context->st);
    }
    for (unsigned i = 0; i < ST_ATTACHMENT_COUNT; i++)
        pipe_resource_reference(&context->attachments[i], NULL);
    st_screen_destroy(&context->frontend);
    if (context->frontend.screen) {
#ifdef DROSS_GL_ZINK_RADV_ENABLED
        if (context->driver == DROSS_GL_ZINK_RADV)
            dross_gl_zink_radv_screen_release(context->frontend.screen);
        else
#endif
            context->frontend.screen->destroy(context->frontend.screen);
    }
    if (context->software_winsys)
        context->software_winsys->destroy(context->software_winsys);
    free(context);
    return 1;
}

int dross_gl_destroy(struct dross_gl_context *context)
{
    return dross_gl_destroy_checked(context, NULL);
}

dross_gl_proc dross_gl_get_proc_address(const char *name)
{
    return name ? _mesa_glapi_get_proc_address(name) : NULL;
}
