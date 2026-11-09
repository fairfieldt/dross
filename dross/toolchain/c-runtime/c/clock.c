/* Native C time uses the delegated boot epoch and the default UTC/C locale. */
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
extern int __secs_to_tm(long long, struct tm *);
time_t time(time_t *out) {
  struct timespec t;
  time_t value = clock_gettime(CLOCK_REALTIME, &t) ? (time_t)-1 : t.tv_sec;
  if (out)
    *out = value;
  return value;
}
struct tm *gmtime_r(const time_t *value, struct tm *out) {
  if (__secs_to_tm(*value, out) < 0) {
    errno = EOVERFLOW;
    return NULL;
  }
  out->tm_isdst = 0;
  out->tm_gmtoff = 0;
  out->tm_zone = "UTC";
  return out;
}
struct tm *localtime_r(const time_t *value, struct tm *out) {
  return gmtime_r(value, out);
}
struct tm *localtime(const time_t *value) {
  static _Thread_local struct tm result;
  return localtime_r(value, &result);
}
size_t strftime(char *out, size_t capacity, const char *format,
                const struct tm *t) {
  static const char *days[] = {"Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"};
  static const char *months[] = {"Jan", "Feb", "Mar", "Apr", "May", "Jun",
                                 "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"};
  size_t n = 0;
  for (; *format; format++) {
    char text[128];
    const char *piece = text;
    if (*format != '%') {
      text[0] = *format;
      text[1] = 0;
    } else {
      format++;
      switch (*format) {
      case '%':
        strcpy(text, "%");
        break;
      case 'Y':
        snprintf(text, sizeof(text), "%04lld", (long long)t->tm_year + 1900);
        break;
      case 'y':
        snprintf(text, sizeof(text), "%02d", ((t->tm_year % 100) + 100) % 100);
        break;
      case 'm':
        snprintf(text, sizeof(text), "%02d", t->tm_mon + 1);
        break;
      case 'd':
        snprintf(text, sizeof(text), "%02d", t->tm_mday);
        break;
      case 'e':
        snprintf(text, sizeof(text), "%2d", t->tm_mday);
        break;
      case 'H':
        snprintf(text, sizeof(text), "%02d", t->tm_hour);
        break;
      case 'M':
        snprintf(text, sizeof(text), "%02d", t->tm_min);
        break;
      case 'S':
        snprintf(text, sizeof(text), "%02d", t->tm_sec);
        break;
      case 'j':
        snprintf(text, sizeof(text), "%03d", t->tm_yday + 1);
        break;
      case 'w':
        snprintf(text, sizeof(text), "%d", t->tm_wday);
        break;
      case 'a':
        if ((unsigned)t->tm_wday > 6)
          return 0;
        piece = days[t->tm_wday];
        break;
      case 'b':
      case 'h':
        if ((unsigned)t->tm_mon > 11)
          return 0;
        piece = months[t->tm_mon];
        break;
      case 'F':
        snprintf(text, sizeof(text), "%04lld-%02d-%02d",
                 (long long)t->tm_year + 1900, t->tm_mon + 1, t->tm_mday);
        break;
      case 'T':
        snprintf(text, sizeof(text), "%02d:%02d:%02d", t->tm_hour, t->tm_min,
                 t->tm_sec);
        break;
      case 'R':
        snprintf(text, sizeof(text), "%02d:%02d", t->tm_hour, t->tm_min);
        break;
      case 'z':
        piece = "+0000";
        break;
      case 'Z':
        piece = "UTC";
        break;
      case 'n':
        piece = "\n";
        break;
      case 't':
        piece = "\t";
        break;
      default:
        if (capacity)
          out[0] = 0;
        return 0;
      }
    }
    size_t length = strlen(piece);
    if (length >= capacity || n >= capacity - length) {
      if (capacity)
        out[0] = 0;
      return 0;
    }
    memcpy(out + n, piece, length);
    n += length;
  }
  if (!capacity)
    return 0;
  out[n] = 0;
  return n;
}
int usleep(unsigned microseconds) {
  struct timespec t = {microseconds / 1000000, (microseconds % 1000000) * 1000};
  return nanosleep(&t, NULL);
}
