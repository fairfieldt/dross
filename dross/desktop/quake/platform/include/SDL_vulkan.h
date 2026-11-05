/* See SDL.h. VkInstance and VkSurfaceKHR come from the Vulkan headers vkQuake includes first. */
#ifndef OSCAR_QUAKE_SDL_VULKAN_H
#define OSCAR_QUAKE_SDL_VULKAN_H
#include "SDL.h"
int SDL_Vulkan_LoadLibrary(const char *path);
void *SDL_Vulkan_GetVkGetInstanceProcAddr(void);
SDL_bool SDL_Vulkan_GetInstanceExtensions(SDL_Window *window, unsigned int *count, const char **names);
SDL_bool SDL_Vulkan_CreateSurface(SDL_Window *window, VkInstance instance, VkSurfaceKHR *surface);
void SDL_Vulkan_GetDrawableSize(SDL_Window *window, int *w, int *h);
#endif
