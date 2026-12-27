/* Minimal freestanding inttypes.h for the bare GNU m68k toolchain (lwext4's printf formats). */
#ifndef _DROSS_INTTYPES_H
#define _DROSS_INTTYPES_H
#include <stdint.h>
#define PRId16 "d"
#define PRIu16 "u"
#define PRIx16 "x"
#define PRId32 "d"
#define PRIu32 "u"
#define PRIx32 "x"
#define PRId64 "lld"
#define PRIu64 "llu"
#define PRIx64 "llx"
#endif
