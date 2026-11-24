#include "../include/oscar_ladybird.h"
_Static_assert(sizeof(OscarLadybirdBytes) == 16, "bytes ABI");
_Static_assert(sizeof(OscarLadybirdEvent) == 528, "event ABI");
_Static_assert(offsetof(OscarLadybirdEvent, text) == 64, "text ABI");
_Static_assert(offsetof(OscarLadybirdEvent, touches) == 80, "touch ABI");
_Static_assert(offsetof(OscarLadybirdEvent, segments) == 272, "preedit ABI");
_Static_assert(sizeof(OscarLadybirdTab) == 48, "tab ABI");
_Static_assert(sizeof(OscarLadybirdChoice) == 40, "choice ABI");
_Static_assert(offsetof(OscarLadybirdChoice, label) == 8, "choice label ABI");
_Static_assert(offsetof(OscarLadybirdChoice, group) == 24, "choice group ABI");
/* Call the real exported bridge from C, not only Rust's declarations. */
int32_t ladybird_c_frame(OscarLadybird *bridge, uint64_t generation, uint32_t width,
    uint32_t height, const uint8_t *rgba, size_t length) {
    OscarLadybirdBytes pixels = { rgba, length };
    return oscar_ladybird_frame(bridge, generation, width, height, pixels);
}
