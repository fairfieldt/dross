// SPDX-License-Identifier: BSD-2-Clause
#undef EGL_EGL_PROTOTYPES
#define EGL_EGL_PROTOTYPES 1
#include "libANGLE/renderer/gl/dross/DisplayLease.h"
#include <native_gl.h>
#include <cstdint>
#include <limits>
#include <map>

static thread_local std::map<EGLDisplay, uint32_t> displays;

extern "C" EGLBoolean ladybird_egl_acquire_display(EGLDisplay display, EGLint* major, EGLint* minor)
{
    if (!eglInitialize(display, major, minor))
        return EGL_FALSE;
    auto& count = displays[display];
    if (count == std::numeric_limits<uint32_t>::max())
        ladybird_gl_retain_custody();
    ++count;
    return EGL_TRUE;
}

extern "C" void ladybird_egl_release_display(EGLDisplay display)
{
    auto entry = displays.find(display);
    if (entry == displays.end() || !entry->second)
        ladybird_gl_retain_custody();
    if (--entry->second)
        return;
    displays.erase(entry);
    // ANGLE keeps its display map in NoDestructor. Explicit termination of the
    // final lease is what releases RendererGL and its admitted native context.
    if (!eglTerminate(display))
        ladybird_gl_retain_custody();
}
