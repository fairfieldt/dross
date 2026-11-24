// SPDX-License-Identifier: BSD-2-Clause
#pragma once
#include <EGL/egl.h>

// EGL initialize/terminate are not reference-counted. Each native compositor
// canvas owns one lease; failed creation releases its lease on the owner thread.
extern "C" EGLBoolean ladybird_egl_acquire_display(EGLDisplay, EGLint*, EGLint*);
extern "C" void ladybird_egl_release_display(EGLDisplay);
