#include "include/core/SkCanvas.h"
#include "include/core/SkData.h"
#include "include/core/SkFont.h"
#include "include/core/SkFontMgr.h"
#include "include/core/SkImageInfo.h"
#include "include/core/SkPaint.h"
#include "include/core/SkSurface.h"
#include "include/ports/SkFontMgr_empty.h"
#include "include/private/base/SkSemaphore.h"
#include "include/gpu/ganesh/GrDirectContext.h"
#include "include/gpu/ganesh/SkSurfaceGanesh.h"
#include "include/gpu/ganesh/gl/GrGLAssembleInterface.h"
#include "include/gpu/ganesh/gl/GrGLDirectContext.h"
#include <native_gl.h>
#include <limits.h>
#include <math.h>
#include <stdio.h>
#include <errno.h>
#include <limits>
#include <thread>
#include <vector>

static int check_pixels(SkSurface& surface, SkFont const& font, int width, int height, uint64_t native = 0)
{
    auto* canvas = surface.getCanvas();
    canvas->clear(SK_ColorWHITE);
    SkPaint paint;
    paint.setColor(SK_ColorRED);
    canvas->drawRect(SkRect::MakeXYWH(8, 8, 32, 32), paint);
    paint.setColor(SK_ColorBLACK);
    canvas->drawSimpleText("Oscar", 5, SkTextEncoding::kUTF8, 4, 80, font, paint);
    std::vector<uint32_t> pixels(width * height);
    auto output_info = SkImageInfo::Make(width, height, kBGRA_8888_SkColorType, kPremul_SkAlphaType);
    auto read = surface.readPixels(output_info, pixels.data(), width * 4, 0, 0);
    if (native && !ladybird_gl_drain(native)) return 7;
    if (!read) return 3;
    if (pixels[16 * width + 16] != SK_ColorRED || pixels[(height - 1) * width + width - 1] != SK_ColorWHITE) return 4;
    size_t ink = 0;
    for (size_t y = 50; y < 90; ++y)
        for (size_t x = 0; x < 60; ++x)
            if (pixels[y * width + x] != SK_ColorWHITE) ++ink;
    if (ink < 50) return 5;
    return 0;
}

extern "C" int ladybird_skia_probe(const void* font_bytes, size_t font_size)
{
    // Call the exported C symbol, including values the Ganesh triangulator can
    // encounter near degenerate edges. A volatile function pointer prevents
    // constant folding from substituting the host compiler's builtin result.
    auto* volatile exponent = &ilogbf;
    for (auto [value, expected] : {
             std::pair { 0.0f, FP_ILOGB0 }, { -0.0f, FP_ILOGB0 },
             { std::numeric_limits<float>::quiet_NaN(), FP_ILOGBNAN },
             { INFINITY, INT_MAX }, { -INFINITY, INT_MAX },
             { std::numeric_limits<float>::denorm_min(), -149 },
             { -std::numeric_limits<float>::denorm_min(), -149 },
             { 0x1.fffffcp-127f, -127 }, { 0x1p-126f, -126 },
             { std::numeric_limits<float>::max(), 127 },
             { 1.0f, 0 }, { -8.0f, 3 }, { 0.125f, -3 } }) {
        if (exponent(value) != expected) return 30;
    }
    auto* volatile inverse_tanh = &atanhf;
    if (inverse_tanh(0.0f) != 0 || !signbit(inverse_tanh(-0.0f))
        || inverse_tanh(std::numeric_limits<float>::denorm_min()) != std::numeric_limits<float>::denorm_min()
        || fabsf(inverse_tanh(0.5f) - 0.549306144f) > 0.0000001f
        || inverse_tanh(-0.5f) != -inverse_tanh(0.5f)
        || inverse_tanh(1.0f) != INFINITY || inverse_tanh(-1.0f) != -INFINITY
        || !isnan(inverse_tanh(2.0f)) || !isnan(inverse_tanh(INFINITY))) return 31;
    errno = 0;
    setbuf(stdout, nullptr);
    if (errno != 0 || fputs("ladybird-skia: native math and unbuffered output checked\n", stdout) < 0) return 32;
    auto manager = SkFontMgr_New_Custom_Empty();
    auto typeface = manager->makeFromData(SkData::MakeWithCopy(font_bytes, font_size));
    if (!typeface) return 2;
    SkFont font(typeface, 20);
    auto raster = SkSurfaces::Raster(SkImageInfo::MakeN32Premul(128, 128));
    if (!raster) return 1;
    if (auto result = check_pixels(*raster, font, 128, 128)) return result;

    // Repeat the complete context lifetime, including a second independent
    // context which deliberately disturbs the current native dispatch.
    for (int iteration = 0; iteration < 3; ++iteration) {
        auto native = ladybird_gl_create(0, 3, 3, 1, 1);
        if (!native) return 10;
        auto interface = GrGLMakeAssembledInterface(&native, [](void* value, char const* name) {
            return ladybird_gl_get_proc_address(*static_cast<uint64_t*>(value), name);
        });
        auto context = interface ? GrDirectContexts::MakeGL(std::move(interface)) : nullptr;
        if (!context) return 11;
        auto other = ladybird_gl_create(1, 3, 0, 2, 2);
        if (!other) return 12;
        if (!ladybird_gl_destroy(other) || !ladybird_gl_make_current(native)) return 13;
        for (auto size : { SkISize::Make(128, 128), SkISize::Make(257, 193), SkISize::Make(64, 96) }) {
            if (!ladybird_gl_resize(native, size.width(), size.height())) return 14;
            auto surface = SkSurfaces::RenderTarget(context.get(), skgpu::Budgeted::kNo,
                SkImageInfo::MakeN32Premul(size.width(), size.height()));
            if (!surface || !surface->recordingContext()) return 15;
            if (auto result = check_pixels(*surface, font, size.width(), size.height(), native)) return 20 + result;
            if (!context->submit(GrSyncCpu::kYes) || !ladybird_gl_drain(native)) return 16;
        }
        context->flushAndSubmit(GrSyncCpu::kYes);
        if (!ladybird_gl_drain(native)) return 17;
        context.reset();
        if (!ladybird_gl_drain(native) || !ladybird_gl_destroy(native)) return 18;
    }
    SkSemaphore started, finished;
    int result = 0;
    std::thread worker([&] { started.wait(); result = 42; finished.signal(); });
    started.signal();
    finished.wait();
    worker.join();
    return result == 42 ? 0 : 6;
}
