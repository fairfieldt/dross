#include <unicode/ubrk.h>
#include <unicode/ucal.h>
#include <unicode/uclean.h>
#include <unicode/ucol.h>
#include <unicode/unorm2.h>
#include <unicode/ustring.h>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <limits>

extern "C" double ladybird_math_sin(double);
extern "C" double ladybird_math_cos(double);
extern "C" double ladybird_math_exp(double);
extern "C" double ladybird_math_log(double);
extern "C" double ladybird_math_pow(double, double);

extern "C" int ladybird_unicode_probe()
{
    UErrorCode status = U_ZERO_ERROR;
    u_init(&status);
    if (U_FAILURE(status)) return 1;
    auto* nfc = unorm2_getNFCInstance(&status);
    char16_t normalized[8] {};
    auto length = unorm2_normalize(nfc, u"e\u0301", 2, normalized, 8, &status);
    if (U_FAILURE(status) || length != 1 || normalized[0] != u'\u00e9') return 2;
    // A flag and a family emoji each form one extended grapheme cluster.
    const char16_t text[] = u"A\U0001f1fa\U0001f1f8\U0001f468\u200d\U0001f469\u200d\U0001f467";
    auto* breaks = ubrk_open(UBRK_CHARACTER, "en", text, sizeof(text)/2-1, &status);
    if (U_FAILURE(status)) return 3;
    int count = 0;
    ubrk_first(breaks);
    while (ubrk_next(breaks) != UBRK_DONE) ++count;
    ubrk_close(breaks);
    if (count != 3) return 4;
    auto* collator = ucol_open("de", &status);
    if (U_FAILURE(status) || ucol_strcoll(collator, u"a", 1, u"b", 1) != UCOL_LESS) return 5;
    ucol_close(collator);
    auto* calendar = ucal_open(u"America/Los_Angeles", -1, "en_US", UCAL_GREGORIAN, &status);
    ucal_setMillis(calendar, 0, &status);
    auto offset = ucal_get(calendar, UCAL_ZONE_OFFSET, &status);
    ucal_close(calendar);
    if (U_FAILURE(status) || offset != -8*60*60*1000) return 6;
    if (ladybird_math_sin(0) != 0 || ladybird_math_cos(0) != 1 || ladybird_math_exp(0) != 1) return 7;
    if (ladybird_math_pow(2, 10) != 1024 || !std::isinf(ladybird_math_log(0)) || !std::isnan(ladybird_math_log(-1))) return 8;
    // These C ABI functions are needed by Skia; exercise the actual exports.
    volatile float one = 1.0f;
    if (::nextafterf(one, 2.0f) != 0x1.000002p0f) return 9;
    volatile double half = 0.5;
    if (std::abs(::atanh(half)-0.5493061443340548) > 1e-15) return 10;
    u_cleanup();
    return 0;
}
