#ifndef DROSS_LIMITS_H
#define DROSS_LIMITS_H
#include_next <limits.h>
#ifndef PATH_MAX
#define PATH_MAX 4096
#endif
#ifndef NAME_MAX
#define NAME_MAX 255
#endif
#endif
