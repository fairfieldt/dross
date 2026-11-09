/* The scanner's private musl FILE never crosses the public C stream ABI. */
#include "stdio_impl.h"
#include <errno.h>
#include <stdlib.h>
#include <wchar.h>
int dross_scan_lockfile(FILE *f) {
  (void)f;
  abort();
}
void dross_scan_unlockfile(FILE *f) {
  (void)f;
  abort();
}
size_t dross_scan_mbrtowc(wchar_t *out, const char *text, size_t length,
                          mbstate_t *state) {
  (void)state;
  if (!text)
    return 0;
  if (!length)
    return (size_t)-2;
  unsigned char c = *text;
  /* Native C starts in the C locale; no setlocale ABI is advertised. */
  if (c >= 128) {
    errno = EILSEQ;
    return (size_t)-1;
  }
  if (out)
    *out = c;
  return c ? 1 : 0;
}
