/* Execute the actual C ABI, including offset reads through delegated files. */
#include <ctype.h>
#include <dross/native_file.h>
#include <errno.h>
#include <fenv.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <time.h>

_Static_assert(sizeof(struct dross_file_info) == 16, "native file info ABI");
_Static_assert(offsetof(struct dross_file_info, flags) == 8, "native file flags ABI");
#define REQUIRE(condition) do { if (!(condition)) return __LINE__; } while (0)

int dross_c_runtime_closure_check(void);

static int rounding_check(void) {
    fenv_t original;
    REQUIRE(fegetenv(&original) == 0);
    const int modes[] = {FE_TONEAREST, FE_DOWNWARD, FE_UPWARD, FE_TOWARDZERO};
    const double positives[] = {2, 2, 3, 2}, negatives[] = {-2, -3, -2, -2};
    int failure = 0;
    for (unsigned i = 0; i < 4; ++i) {
        if (fesetround(modes[i]) || fegetround() != modes[i]) { failure = __LINE__; break; }
        volatile double a = 2.25, b = -2.25, tie = 2.5;
        volatile float af = 2.25f, bf = -2.25f, tief = 2.5f;
        if (i == 0) { a = 2.5; b = -2.5; af = 2.5f; bf = -2.5f; }
        if (rint(a) != positives[i] || rint(b) != negatives[i] ||
            rintf(af) != positives[i] || rintf(bf) != negatives[i] ||
            lrintf(af) != positives[i] || lrintf(bf) != negatives[i] ||
            lround(tie) != 3 || lround(-tie) != -3 ||
            lroundf(tief) != 3 || lroundf(-tief) != -3) { failure = __LINE__; break; }
        feclearexcept(FE_ALL_EXCEPT);
        if (nearbyint(a) != positives[i] || nearbyintf(bf) != negatives[i] ||
            fetestexcept(FE_INEXACT)) { failure = __LINE__; break; }
        feraiseexcept(FE_INVALID | FE_INEXACT);
        if (nearbyint(b) != negatives[i] || nearbyintf(af) != positives[i] ||
            fetestexcept(FE_INVALID | FE_INEXACT) != (FE_INVALID | FE_INEXACT)) {
            failure = __LINE__; break;
        }
    }
    if (fesetenv(&original)) return __LINE__;
    return failure;
}

static unsigned char pattern(uint64_t at) { return (unsigned char)(at * 37 + 11); }

static int file_check(void) {
    FILE *file = fopen("range.bin", "rb");
    REQUIRE(file);
    REQUIRE(setvbuf(file, NULL, _IONBF, 0) == 0);
    REQUIRE(fseek(file, 97, SEEK_SET) == 0);
    struct dross_file_info info = {0, 0, UINT32_MAX};
    REQUIRE(dross_file_get_info(file, &info) == 0);
    REQUIRE(info.size == 196731 && info.flags == (DROSS_FILE_REGULAR | DROSS_FILE_SEEKABLE));
    REQUIRE(info.reserved == 0 && ftell(file) == 97);
    unsigned char *output = malloc(131078);
    REQUIRE(output && dross_file_read_exact_at(file, output, 131078, 13) == 0);
    for (size_t i = 0; i < 131078; ++i) REQUIRE(output[i] == pattern(i + 13));
    REQUIRE(ftell(file) == 97 && !feof(file) && !ferror(file));
    REQUIRE(fgetc(file) == pattern(97) && ftell(file) == 98);
    REQUIRE(fseek(file, 0, SEEK_END) == 0 && fgetc(file) == EOF && feof(file));
    REQUIRE(dross_file_read_exact_at(file, output, 257, 17) == 0);
    for (size_t i = 0; i < 257; ++i) REQUIRE(output[i] == pattern(i + 17));
    REQUIRE(ftell(file) == 196731 && feof(file) && !ferror(file));
    memset(output, 0x99, 8);
    errno = 0;
    REQUIRE(dross_file_read_exact_at(file, output, 8, 196728) == -1 && errno == EIO);
    for (size_t i = 0; i < 8; ++i) REQUIRE(output[i] == 0);
    REQUIRE(ftell(file) == 196731 && feof(file) && !ferror(file));
    memset(output, 0x99, 8);
    REQUIRE(dross_file_read_exact_at(file, output, 8, UINT64_MAX - 2) == -1 && errno == EINVAL);
    for (size_t i = 0; i < 8; ++i) REQUIRE(output[i] == 0);
    REQUIRE(dross_file_read_exact_at(file, NULL, 0, UINT64_MAX) == 0);
    REQUIRE(ftell(file) == 196731 && feof(file) && !ferror(file));
    REQUIRE(fwrite("x", 1, 1, file) == 0 && errno == EBADF && ferror(file));
    REQUIRE(dross_file_read_exact_at(file, output, 8, 0) == 0);
    REQUIRE(ftell(file) == 196731 && feof(file) && ferror(file));
    free(output);
    REQUIRE(fclose(file) == 0);
    file = tmpfile();
    REQUIRE(file && fwrite("abcdefghijkl", 1, 12, file) == 12 && fseek(file, 5, SEEK_SET) == 0);
    REQUIRE(dross_file_get_info(file, &info) == 0 && info.size == 12 && info.flags == DROSS_FILE_SEEKABLE);
    unsigned char text[8];
    REQUIRE(dross_file_read_exact_at(file, text, 5, 2) == 0 && !memcmp(text, "cdefg", 5));
    REQUIRE(ftell(file) == 5 && !feof(file) && !ferror(file));
    memset(text, 0x99, sizeof(text));
    REQUIRE(fseek(file, 10, SEEK_SET) == 0 && fread(text, 1, sizeof(text), file) == 2);
    REQUIRE(text[0] == 'k' && text[1] == 'l');
    for (size_t i = 2; i < sizeof(text); ++i) REQUIRE(text[i] == 0x99);
    REQUIRE(fclose(file) == 0);
    file = tmpfile();
    REQUIRE(file);
    REQUIRE(setvbuf(file, NULL, _IOFBF, 32) != 0 && errno == ENOTSUP);
    REQUIRE(setvbuf(file, NULL, 999, 32) != 0 && errno == EINVAL);
    REQUIRE(setvbuf(file, NULL, _IONBF, 0) == 0 && fclose(file) == 0);
    file = fopen("write-only.tmp", "wb");
    REQUIRE(file && fread(text, 1, 1, file) == 0 && ferror(file) && errno == EBADF);
    long before = ftell(file);
    REQUIRE(dross_file_read_exact_at(file, text, 1, 0) == -1 && errno == EBADF);
    REQUIRE(ferror(file) && ftell(file) == before);
    REQUIRE(fclose(file) == 0 && remove("write-only.tmp") == 0);
    REQUIRE(fopen("write-only.tmp", "rb") == NULL && errno == ENOENT);
    REQUIRE(dross_file_get_info(stdout, &info) == -1 && errno == ESPIPE);
    return 0;
}

int dross_c_runtime_closure_check(void) {
    int result = rounding_check();
    if (result) return result;
    REQUIRE((islower)('a') && (islower)('z') && !(islower)('A') && !(islower)(EOF));
    div_t value = div(-17, 5);
    REQUIRE(value.quot == -3 && value.rem == -2);
    srand(1);
    int first[8];
    for (unsigned i = 0; i < 8; ++i) first[i] = rand();
    REQUIRE(first[0] == 0 && first[1] == 740882966 && first[2] == 1616430695);
    srand(1);
    for (unsigned i = 0; i < 8; ++i) REQUIRE(rand() == first[i]);
    struct timeval now;
    REQUIRE(gettimeofday(&now, NULL) == 0 && now.tv_sec > 0 && now.tv_usec >= 0 && now.tv_usec < 1000000);
    REQUIRE(setvbuf(stdout, NULL, _IONBF, 0) == 0 && setvbuf(stderr, NULL, _IONBF, 0) == 0);
    errno = ENOENT;
    perror("native-runtime-perror");
    REQUIRE(errno == ENOENT);
    return file_check();
}
