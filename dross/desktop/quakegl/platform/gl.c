/*
 * The SDL 2 OpenGL calls QuakeSpasm makes, on EGL. Mesa here has no window system, so the engine draws in a pbuffer and each
 * finished frame is flipped by the GPU, read back, and handed to the window server in the window's native Memory.
 */
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <time.h>

#include "SDL.h"
#include "SDL_opengl.h"

extern unsigned char *oscar_surface (void);
extern int oscar_wait_frame (unsigned long long ms);
extern void oscar_present (void);
extern void oscar_window_size (int *w, int *h);

/* A jump through a pointer EGL fills in: no prototypes, so the engine's own declarations stand. */
#if defined(__aarch64__)
#define T(name) \
    void *oscar_##name; \
    __asm__ (".pushsection .text\n.globl " #name "\n.type " #name ", @function\n" #name \
             ":\n\tadrp x16, :got:oscar_" #name "\n\tldr x16, [x16, :got_lo12:oscar_" #name "]\n\tldr x16, [x16]\n\tbr x16\n.size " #name ", .-" #name "\n.popsection\n");
#elif defined(__riscv)
#define T(name)                                                                                                     \
	void *oscar_##name;                                                                                             \
	__asm__ (".pushsection .text\n.globl " #name "\n.type " #name ", @function\n" #name                             \
			 ":\n\tla t0, oscar_" #name "\n\tld t0, 0(t0)\n\tjr t0\n.size " #name ", .-" #name "\n.popsection\n");
#else
#error Unsupported Quake OpenGL dispatch architecture
#endif
#include "gl-functions.h"
#undef T

static const char *const NAMES[] = {
#define T(name) #name,
#include "gl-functions.h"
#undef T
};
static void **const POINTERS[] = {
#define T(name) &oscar_##name,
#include "gl-functions.h"
#undef T
};

static unsigned long long now_ns (void)
{
	struct timespec now;
	clock_gettime (CLOCK_MONOTONIC, &now);
	return (unsigned long long)now.tv_sec * 1000000000u + (unsigned long long)now.tv_nsec;
}

static EGLDisplay display;
static EGLConfig config;
static EGLSurface surface;
static int depth = 24, stencil = 8, width, height;
static GLuint flip_framebuffer, flip_renderbuffer;
static PFNGLBINDFRAMEBUFFERPROC bind_framebuffer;
static PFNGLBLITFRAMEBUFFERPROC blit_framebuffer;

Uint32 SDL_GetTicks (void)
{
	return (Uint32)(now_ns () / 1000000u);
}

int SDL_GL_SetAttribute (SDL_GLattr attr, int value)
{
	if (attr == SDL_GL_DEPTH_SIZE)
		depth = value;
	else if (attr == SDL_GL_STENCIL_SIZE)
		stencil = value;
	return 0;
}

int SDL_GL_GetAttribute (SDL_GLattr attr, int *value)
{
	*value = attr == SDL_GL_DEPTH_SIZE ? depth : attr == SDL_GL_STENCIL_SIZE ? stencil : 0;
	return 0;
}

void *SDL_GL_GetProcAddress (const char *name)
{
	return (void *)eglGetProcAddress (name);
}

SDL_GLContext SDL_GL_CreateContext (SDL_Window *window)
{
	PFNEGLGETPLATFORMDISPLAYEXTPROC get_display = (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress ("eglGetPlatformDisplayEXT");
	EGLint major, minor, configs = 0;
	display = get_display (EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, NULL);
	if (display == EGL_NO_DISPLAY || !eglInitialize (display, &major, &minor) || !eglBindAPI (EGL_OPENGL_API))
		return NULL;
	const EGLint attributes[] = {
		EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT, EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8,
		EGL_DEPTH_SIZE, depth, EGL_STENCIL_SIZE, stencil, EGL_NONE,
	};
	if (!eglChooseConfig (display, attributes, &config, 1, &configs) || !configs)
		return NULL;
	oscar_window_size (&width, &height);
	const EGLint size[] = {EGL_WIDTH, width, EGL_HEIGHT, height, EGL_NONE};
	surface = eglCreatePbufferSurface (display, config, size);
	EGLContext context = eglCreateContext (display, config, EGL_NO_CONTEXT, NULL);
	if (surface == EGL_NO_SURFACE || context == EGL_NO_CONTEXT || !eglMakeCurrent (display, surface, surface, context))
		return NULL;
	for (unsigned i = 0; i < sizeof NAMES / sizeof *NAMES; ++i)
		*POINTERS[i] = (void *)eglGetProcAddress (NAMES[i]);

	PFNGLGENFRAMEBUFFERSPROC gen_framebuffers = (PFNGLGENFRAMEBUFFERSPROC)eglGetProcAddress ("glGenFramebuffers");
	PFNGLGENRENDERBUFFERSPROC gen_renderbuffers = (PFNGLGENRENDERBUFFERSPROC)eglGetProcAddress ("glGenRenderbuffers");
	PFNGLBINDRENDERBUFFERPROC bind_renderbuffer = (PFNGLBINDRENDERBUFFERPROC)eglGetProcAddress ("glBindRenderbuffer");
	PFNGLRENDERBUFFERSTORAGEPROC renderbuffer_storage = (PFNGLRENDERBUFFERSTORAGEPROC)eglGetProcAddress ("glRenderbufferStorage");
	PFNGLFRAMEBUFFERRENDERBUFFERPROC framebuffer_renderbuffer = (PFNGLFRAMEBUFFERRENDERBUFFERPROC)eglGetProcAddress ("glFramebufferRenderbuffer");
	bind_framebuffer = (PFNGLBINDFRAMEBUFFERPROC)eglGetProcAddress ("glBindFramebuffer");
	blit_framebuffer = (PFNGLBLITFRAMEBUFFERPROC)eglGetProcAddress ("glBlitFramebuffer");
	gen_framebuffers (1, &flip_framebuffer);
	gen_renderbuffers (1, &flip_renderbuffer);
	bind_renderbuffer (GL_RENDERBUFFER, flip_renderbuffer);
	renderbuffer_storage (GL_RENDERBUFFER, GL_RGBA8, width, height);
	bind_framebuffer (GL_FRAMEBUFFER, flip_framebuffer);
	framebuffer_renderbuffer (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, flip_renderbuffer);
	bind_framebuffer (GL_FRAMEBUFFER, 0);

	return context;
}

void SDL_GL_DeleteContext (SDL_GLContext context) {}
int SDL_GL_SetSwapInterval (int interval) { return interval ? -1 : 0; }
int SDL_GL_GetSwapInterval (void) { return 0; }
int SDL_SetWindowBrightness (SDL_Window *window, float brightness) { return -1; }
int SDL_SetWindowGammaRamp (SDL_Window *window, const Uint16 *red, const Uint16 *green, const Uint16 *blue) { return -1; }
int SDL_GetWindowGammaRamp (SDL_Window *window, Uint16 *red, Uint16 *green, Uint16 *blue) { return -1; }

void SDL_GL_SwapWindow (SDL_Window *window)
{
	/* A frame that finds the window server still holding the last one is dropped, so the game keeps its own rate. */
	glFinish ();
	if (!oscar_wait_frame (0))
		return;
	bind_framebuffer (GL_DRAW_FRAMEBUFFER, flip_framebuffer);
	blit_framebuffer (0, 0, width, height, 0, height, width, 0, GL_COLOR_BUFFER_BIT, GL_NEAREST);
	bind_framebuffer (GL_READ_FRAMEBUFFER, flip_framebuffer);
	glReadPixels (0, 0, width, height, GL_BGRA, GL_UNSIGNED_BYTE, oscar_surface ());
	bind_framebuffer (GL_FRAMEBUFFER, 0);
	oscar_present ();
}
