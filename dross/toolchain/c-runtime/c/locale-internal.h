/* Only the immutable C/POSIX locale is supported. Never use musl's TCB. */
#ifndef DROSS_LOCALE_INTERNAL_H
#define DROSS_LOCALE_INTERNAL_H
#include <locale.h>
#include <langinfo.h>
#include <stddef.h>
#define _LOCALE_IMPL_H
struct __locale_map {
  const void *map;
  size_t map_size;
  char name[24];
  const struct __locale_map *next;
};
struct __locale_struct { const struct __locale_map *cat[6]; };
extern const struct __locale_struct dross_c_locale;
locale_t dross_current_locale(void);
const char *__lctrans(const char *, const struct __locale_map *);
char *__nl_langinfo_l(nl_item, locale_t);
#define CURRENT_LOCALE dross_current_locale()
#define LCTRANS(message, category, locale) __lctrans(message, (locale)->cat[category])
#endif
