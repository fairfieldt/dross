// SPDX-License-Identifier: BSD-2-Clause
#pragma once
#include <Compositor/SkiaBackendContext.h>

namespace Gfx {
RefPtr<SkiaBackendContext> create_native_gl_backend();
}
