/* vkQuake's SDL 2 declarations, and what QuakeSpasm uses besides: OpenGL, gamma and the tick count. */
#ifndef OSCAR_SDL_GL_H
#define OSCAR_SDL_GL_H
#include "../../../quake/platform/include/SDL.h"

#define SDL_WINDOW_OPENGL 0x2

typedef void *SDL_GLContext;
typedef enum { SDL_GL_DEPTH_SIZE = 6, SDL_GL_STENCIL_SIZE = 7, SDL_GL_MULTISAMPLEBUFFERS = 13, SDL_GL_MULTISAMPLESAMPLES = 14 } SDL_GLattr;

int SDL_GL_SetAttribute(SDL_GLattr attr, int value);
int SDL_GL_GetAttribute(SDL_GLattr attr, int *value);
SDL_GLContext SDL_GL_CreateContext(SDL_Window *window);
void SDL_GL_DeleteContext(SDL_GLContext context);
void *SDL_GL_GetProcAddress(const char *name);
int SDL_GL_SetSwapInterval(int interval);
int SDL_GL_GetSwapInterval(void);
void SDL_GL_SwapWindow(SDL_Window *window);
int SDL_SetWindowBrightness(SDL_Window *window, float brightness);
int SDL_SetWindowGammaRamp(SDL_Window *window, const Uint16 *red, const Uint16 *green, const Uint16 *blue);
int SDL_GetWindowGammaRamp(SDL_Window *window, Uint16 *red, Uint16 *green, Uint16 *blue);
Uint32 SDL_GetTicks(void);
#endif
