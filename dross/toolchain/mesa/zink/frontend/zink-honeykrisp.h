#ifndef DROSS_GL_ZINK_RADV_H
#define DROSS_GL_ZINK_RADV_H
#include <vulkan/vulkan_core.h>
#include "dross_gl.h"

struct pipe_screen;
struct pipe_screen *dross_gl_zink_radv_screen(void);
void dross_gl_zink_radv_screen_release(struct pipe_screen *screen);
int dross_gl_zink_radv_drain(struct pipe_screen *screen, struct dross_gl_drain_error *error);
void dross_gl_retain_gpu_custody(const struct dross_gl_drain_error *error) __attribute__((noreturn));
PFN_vkGetInstanceProcAddr dross_zink_instance_proc_addr(void);
PFN_vkGetDeviceProcAddr dross_zink_device_proc_addr(void);
#endif
