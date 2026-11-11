/* Exercise the native numeric C ABI, including the FP mode used by Mesa. */
#include <ctype.h>
#include <errno.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define REQUIRE(condition) do { if (!(condition)) return __LINE__; } while (0)

enum rounding { NEAREST, DOWNWARD, UPWARD, TOWARD_ZERO };

static uint64_t fp_control(void)
{
#if defined(__x86_64__)
    uint32_t value;
    __asm__ volatile("stmxcsr %0" : "=m"(value));
    return value;
#elif defined(__aarch64__)
    uint64_t value;
    __asm__ volatile("mrs %0, fpcr" : "=r"(value));
    return value;
#elif defined(__riscv) && __riscv_xlen == 64
    unsigned value;
    __asm__ volatile("frrm %0" : "=r"(value));
    return value;
#endif
}

static void fp_restore(uint64_t value)
{
#if defined(__x86_64__)
    uint32_t control = value;
    __asm__ volatile("ldmxcsr %0" : : "m"(control) : "memory");
#elif defined(__aarch64__)
    __asm__ volatile("msr fpcr, %0\nisb" : : "r"(value) : "memory");
#elif defined(__riscv) && __riscv_xlen == 64
    __asm__ volatile("fsrm %0" : : "r"((unsigned)value) : "memory");
#endif
}

static void fp_rounding(uint64_t original, enum rounding mode)
{
#if defined(__x86_64__)
    fp_restore((original & ~UINT64_C(0x6000)) | (uint64_t)mode << 13);
#elif defined(__aarch64__)
    static const unsigned bits[] = {0, 2, 1, 3};
    fp_restore((original & ~(UINT64_C(3) << 22)) | (uint64_t)bits[mode] << 22);
#elif defined(__riscv) && __riscv_xlen == 64
    static const unsigned bits[] = {0, 2, 3, 1};
    fp_restore(bits[mode]);
#endif
}

static int rounding_check(void)
{
    static const double positive[] = {2.5, 2.75, 2.25, 2.75};
    static const double negative[] = {-2.5, -2.25, -2.75, -2.75};
    static const long expected_positive[] = {2, 2, 3, 2};
    static const long expected_negative[] = {-2, -3, -2, -2};
    uint64_t original = fp_control();
    int failure = 0;
    for (unsigned mode = NEAREST; mode <= TOWARD_ZERO; mode++) {
        fp_rounding(original, mode);
        /* Volatile inputs and out-of-line calls prevent constant folding. */
        volatile double a = positive[mode], b = negative[mode], tie = 2.5;
        if (lrint(a) != expected_positive[mode] ||
            lrint(b) != expected_negative[mode] ||
            llrint(a) != expected_positive[mode] ||
            llrint(b) != expected_negative[mode] ||
            rint(a) != expected_positive[mode] ||
            rint(b) != expected_negative[mode] ||
            llround(tie) != 3 || llround(-tie) != -3 ||
            round(tie) != 3 || round(-tie) != -3) {
            failure = __LINE__;
            break;
        }
    }
    fp_restore(original);
    return failure;
}

int dross_c_numbers_check(void)
{
    /* AGX's min/max lowering uses the real double-classification symbol. */
    int (*volatile classify)(double) = __fpclassify;
    volatile double values[] = {0.0, -0.0, INFINITY, NAN, 0x1p-1023, 1.0};
    const int classes[] = {FP_ZERO, FP_ZERO, FP_INFINITE, FP_NAN, FP_SUBNORMAL, FP_NORMAL};
    for (unsigned i = 0; i < sizeof(values) / sizeof(values[0]); ++i)
        REQUIRE(classify(values[i]) == classes[i]);

    /* Parenthesized names call the symbols rather than ctype macros. */
    REQUIRE((isdigit)('0') && (isdigit)('9'));
    REQUIRE(!(isdigit)('/') && !(isdigit)(':') && !(isdigit)(EOF));
    char *end;
    errno = 0;
    REQUIRE(strtod("  -1.25e+2!", &end) == -125.0 && *end == '!' && !errno);
    REQUIRE(strtod("0x1.fp+3z", &end) == 15.5 && *end == 'z');
    REQUIRE(strtod(".5f", &end) == 0.5 && *end == 'f');
    REQUIRE(strtod("1.25e-2f", &end) == 0.0125 && *end == 'f');
    REQUIRE(strtod("1e+suffix", &end) == 1.0 && *end == 'e');
    const char *invalid = ".bad";
    REQUIRE(strtod(invalid, &end) == 0.0 && end == invalid);
    double negative_zero = strtod("-0.0!", &end);
    REQUIRE(negative_zero == 0.0 && signbit(negative_zero) && *end == '!');
    REQUIRE(isinf(strtod("infinity!", &end)) && *end == '!');
    REQUIRE(isnan(strtod("nan!", &end)) && *end == '!');
    errno = 0;
    REQUIRE(isinf(strtod("1e999!", &end)) && *end == '!' && errno == ERANGE);
    errno = 0;
    REQUIRE(strtod("1e-999!", &end) == 0.0 && *end == '!' && errno == ERANGE);
    errno = 0;
    REQUIRE(strtof("1.25!", &end) == 1.25f && *end == '!' && !errno);
    REQUIRE(strtold("1.25!", &end) == 1.25L && *end == '!');
    return rounding_check();
}

#ifdef DROSS_NUMBERS_STANDALONE
int main(void)
{
    int result = dross_c_numbers_check();
    if (result)
        fprintf(stderr, "numeric C ABI failed at line %d\n", result);
    else
        puts("numeric C ABI: decimal/hex/partial/overflow parsing and all FP rounding modes passed");
    return result != 0;
}
#endif
