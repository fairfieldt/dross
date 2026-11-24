/* C/POSIX locale semantics over native streams; no locale files or Unix TCB. */
#include <ctype.h>
#include <errno.h>
#include <langinfo.h>
#include <limits.h>
#include <locale.h>
#include <nl_types.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>
#include <wctype.h>
#include "locale-internal.h"

const struct __locale_struct dross_c_locale = {0};
static _Thread_local locale_t selected = LC_GLOBAL_LOCALE;

static int c_locale(locale_t locale) {
  return locale == (locale_t)&dross_c_locale || locale == LC_GLOBAL_LOCALE;
}
locale_t dross_current_locale(void) { return (locale_t)&dross_c_locale; }
locale_t newlocale(int mask, const char *name, locale_t base) {
  if ((mask & ~LC_ALL_MASK) || !name || (base && !c_locale(base))) {
    errno = EINVAL;
    return NULL;
  }
  if (!*name) {
    name = getenv("LC_ALL");
    if (!name || !*name) name = getenv("LANG");
    if (!name || !*name) name = "C";
  }
  if (strcmp(name, "C") && strcmp(name, "POSIX")) {
    errno = ENOENT;
    return NULL;
  }
  /* All supported categories are identical immutable data. Sharing this
   * object requires no allocation and remains valid after any freelocale. */
  return (locale_t)&dross_c_locale;
}
void freelocale(locale_t locale) {
  if (!c_locale(locale)) errno = EINVAL;
}
locale_t uselocale(locale_t locale) {
  locale_t previous = selected;
  if (!locale) return previous;
  if (!c_locale(locale)) { errno = EINVAL; return NULL; }
  selected = locale;
  return previous;
}
const char *__lctrans(const char *message, const struct __locale_map *map) {
  /* A non-C map cannot be obtained from the native locale API. */
  if (map) abort();
  return message;
}
const char *__tm_to_tzname(const struct tm *tm) {
  return tm->tm_zone ? tm->tm_zone : "";
}
size_t __ctype_get_mb_cur_max(void) { return 1; }
int isupper_l(int c, locale_t locale) {
  (void)locale;
  return (unsigned)c - 'A' < 26;
}
int iswlower_l(wint_t c, locale_t locale) {
  (void)locale;
  return c - L'a' < 26;
}
float strtof_l(const char *s, char **end, locale_t locale) {
  (void)locale;
  return strtof(s, end);
}
double strtod_l(const char *s, char **end, locale_t locale) {
  (void)locale;
  return strtod(s, end);
}
long double strtold_l(const char *s, char **end, locale_t locale) {
  (void)locale;
  return strtold(s, end);
}
size_t mbrtowc(wchar_t *out, const char *s, size_t n, mbstate_t *state) {
  if (!s) { if (state) memset(state, 0, sizeof(*state)); return 0; }
  if (!n) return (size_t)-2;
  unsigned char c = *s;
  if (c >= 128) { errno = EILSEQ; return (size_t)-1; }
  if (out) *out = c;
  if (state) memset(state, 0, sizeof(*state));
  return c != 0;
}
size_t mbrlen(const char *s, size_t n, mbstate_t *state) {
  return mbrtowc(NULL, s, n, state);
}
int mbtowc(wchar_t *out, const char *s, size_t n) {
  if (!s) return 0;
  size_t result = mbrtowc(out, s, n, NULL);
  return result >= (size_t)-2 ? -1 : (int)result;
}
size_t wcrtomb(char *s, wchar_t c, mbstate_t *state) {
  if (!s) { if (state) memset(state, 0, sizeof(*state)); return 1; }
  if ((unsigned)c >= 128) { errno = EILSEQ; return (size_t)-1; }
  *s = c;
  if (state) memset(state, 0, sizeof(*state));
  return 1;
}
size_t mbsnrtowcs(wchar_t *out, const char **source, size_t bytes, size_t count, mbstate_t *state) {
  const char *s = *source;
  size_t n = 0;
  while (bytes && (!out || n < count)) {
    wchar_t c;
    if (mbrtowc(&c, s, 1, state) == (size_t)-1) {
      if (out) *source = s;
      return (size_t)-1;
    }
    if (out) out[n] = c;
    if (!c) { s = NULL; break; }
    s++; bytes--; n++;
  }
  if (out) *source = s;
  return n;
}
size_t mbsrtowcs(wchar_t *out, const char **source, size_t count, mbstate_t *state) {
  return mbsnrtowcs(out, source, (size_t)-1, count, state);
}
size_t wcsnrtombs(char *out, const wchar_t **source, size_t wide, size_t bytes, mbstate_t *state) {
  const wchar_t *s = *source;
  size_t n = 0;
  while (wide && (!out || n < bytes)) {
    char c;
    if (wcrtomb(&c, *s, state) == (size_t)-1) {
      if (out) *source = s;
      return (size_t)-1;
    }
    if (out) out[n] = c;
    if (!c) { s = NULL; break; }
    s++; wide--; n++;
  }
  if (out) *source = s;
  return n;
}
extern void dross_file_set_error(FILE *);
wint_t fputwc(wchar_t c, FILE *stream) {
  char out;
  if (wcrtomb(&out, c, NULL) == (size_t)-1) {
    dross_file_set_error(stream);
    return WEOF;
  }
  return fwrite(&out, 1, 1, stream) == 1 ? (wint_t)c : WEOF;
}
wint_t getwc(FILE *stream) {
  int c = fgetc(stream);
  if (c == EOF) return WEOF;
  if (c >= 128) { errno = EILSEQ; dross_file_set_error(stream); return WEOF; }
  return c;
}
wint_t fgetwc(FILE *stream) { return getwc(stream); }
wint_t ungetwc(wint_t c, FILE *stream) {
  if (c == WEOF) return WEOF;
  if (c >= 128) { errno = EILSEQ; return WEOF; }
  return ungetc(c, stream) == EOF ? WEOF : c;
}
/* No message-catalog capability is exposed. Failure retains POSIX's explicit
 * default-message behavior, rather than claiming to have opened a catalog. */
nl_catd catopen(const char *name, int flag) {
  (void)name; (void)flag;
  errno = ENOENT;
  return (nl_catd)-1;
}
char *catgets(nl_catd catalog, int set, int message, const char *fallback) {
  (void)catalog; (void)set; (void)message;
  errno = EBADF;
  return (char *)fallback;
}
int catclose(nl_catd catalog) { (void)catalog; errno = EBADF; return -1; }
/* The C locale is the only locale: setlocale accepts "C", "POSIX" and the
 * empty name (which also gives the C locale here) and refuses others. */
char *setlocale(int category, const char *name) {
  if (category < LC_CTYPE || category > LC_ALL) {
    errno = EINVAL;
    return NULL;
  }
  if (name && *name && strcmp(name, "C") && strcmp(name, "POSIX"))
    return NULL;
  return "C";
}
struct lconv *localeconv(void) {
  static struct lconv c = {
      .decimal_point = ".",      .thousands_sep = "",     .grouping = "",
      .int_curr_symbol = "",     .currency_symbol = "",   .mon_decimal_point = "",
      .mon_thousands_sep = "",   .mon_grouping = "",      .positive_sign = "",
      .negative_sign = "",       .int_frac_digits = CHAR_MAX, .frac_digits = CHAR_MAX,
      .p_cs_precedes = CHAR_MAX, .p_sep_by_space = CHAR_MAX, .n_cs_precedes = CHAR_MAX,
      .n_sep_by_space = CHAR_MAX, .p_sign_posn = CHAR_MAX, .n_sign_posn = CHAR_MAX,
      .int_p_cs_precedes = CHAR_MAX, .int_p_sep_by_space = CHAR_MAX,
      .int_n_cs_precedes = CHAR_MAX, .int_n_sep_by_space = CHAR_MAX,
      .int_p_sign_posn = CHAR_MAX, .int_n_sign_posn = CHAR_MAX,
  };
  return &c;
}
/* Collation in the C locale is byte order. */
int strcoll(const char *a, const char *b) { return strcmp(a, b); }
/* Native processes have no command processor and no temporary-name space. */
int system(const char *command) {
  if (!command)
    return 0;
  errno = ENOSYS;
  return -1;
}
char *tmpnam(char *out) {
  (void)out;
  errno = ENOTSUP;
  return NULL;
}
