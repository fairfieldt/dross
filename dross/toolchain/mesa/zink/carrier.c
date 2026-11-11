/* CPU/static-link carrier only: no native startup or rendering acceptance. */
#include "dross_gl.h"
#include "zink-honeykrisp.h"
#include "native_agx.h"
#include <stdio.h>
#include <time.h>

int dross_zink_link_carrier(uint32_t delegated_channel);

/* Production shared native-gl supplies its existing Rust custody owner. This
 * carrier's real failure path stays alive with its resources, never returns a
 * successful drain, and is not linked into libdross_gl_frontend.a. */
void __attribute__((noreturn))
dross_gl_retain_gpu_custody(const struct dross_gl_drain_error *error)
{
    fprintf(stderr, "GL custody retained: stage=%d errno=%d driver=%d\n",
            error->stage, error->error_number, error->driver_status);
    for (;;) {
        const struct timespec interval = {.tv_sec=1};
        nanosleep(&interval, NULL);
    }
}

int dross_zink_link_carrier(uint32_t delegated_channel)
{
    if (dross_agx_initialize(delegated_channel) < 0) return 1;
    for (int api=DROSS_GL_CORE; api<=DROSS_GL_ES; ++api) {
        struct dross_gl_create_error creation;
        struct dross_gl_context *context=dross_gl_create_hardware(
            DROSS_GL_ZINK_HONEYKRISP, api, 3, api==DROSS_GL_CORE ? 2 : 0, 16, 16, &creation);
        if (!context) return 2;
        const char *names[]={"glCreateShader","glDrawArrays","glReadPixels","glGetError"};
        int missing=0;
        for (unsigned i=0;i<sizeof(names)/sizeof(names[0]);++i)
            if (!dross_gl_get_proc_address(names[i])) missing=1;
        struct dross_gl_drain_error failure;
        if (!dross_gl_drain(context,&failure)) dross_gl_retain_gpu_custody(&failure);
        if (dross_gl_destroy(context)<0) {
            dross_gl_drain(context,&failure);
            dross_gl_retain_gpu_custody(&failure);
        }
        if (missing) return 3;
    }
    return 0;
}
