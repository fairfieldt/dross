#include "include/core/SkCanvas.h"
#include "include/core/SkData.h"
#include "include/core/SkFont.h"
#include "include/core/SkFontMgr.h"
#include "include/core/SkImageInfo.h"
#include "include/core/SkPaint.h"
#include "include/core/SkSurface.h"
#include "include/ports/SkFontMgr_empty.h"
#include "include/private/base/SkSemaphore.h"
#include <thread>
#include <vector>

extern "C" int ladybird_skia_probe(const void* font_bytes, size_t font_size)
{
    auto surface = SkSurfaces::Raster(SkImageInfo::MakeN32Premul(128, 128));
    if (!surface) return 1;
    auto* canvas = surface->getCanvas();
    canvas->clear(SK_ColorWHITE);
    SkPaint paint;
    paint.setColor(SK_ColorRED);
    canvas->drawRect(SkRect::MakeXYWH(8, 8, 32, 32), paint);
    auto manager = SkFontMgr_New_Custom_Empty();
    auto typeface = manager->makeFromData(SkData::MakeWithCopy(font_bytes, font_size));
    if (!typeface) return 2;
    SkFont font(typeface, 20);
    paint.setColor(SK_ColorBLACK);
    canvas->drawSimpleText("Oscar", 5, SkTextEncoding::kUTF8, 4, 80, font, paint);
    std::vector<uint32_t> pixels(128 * 128);
    auto output_info = SkImageInfo::Make(128, 128, kBGRA_8888_SkColorType, kPremul_SkAlphaType);
    if (!surface->readPixels(output_info, pixels.data(), 128 * 4, 0, 0)) return 3;
    if (pixels[16 * 128 + 16] != SK_ColorRED || pixels[127 * 128 + 127] != SK_ColorWHITE) return 4;
    size_t ink = 0;
    for (size_t y = 50; y < 90; ++y)
        for (size_t x = 0; x < 80; ++x)
            if (pixels[y * 128 + x] != SK_ColorWHITE) ++ink;
    if (ink < 50) return 5;
    SkSemaphore started, finished;
    int result = 0;
    std::thread worker([&] { started.wait(); result = 42; finished.signal(); });
    started.signal();
    finished.wait();
    worker.join();
    return result == 42 ? 0 : 6;
}
