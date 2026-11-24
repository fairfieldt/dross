/* Native C time uses the delegated boot epoch and the default UTC/C locale. */
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <sys/time.h>
extern int __secs_to_tm(long long, struct tm *);
extern long long __tm_to_secs(const struct tm *);
char *tzname[2] = {"UTC", "UTC"};
int gettimeofday(struct timeval *out, void *timezone) {
  /* Native processes receive an explicit wall-clock anchor. Obsolete timezone
   * output is unsupported; the engine handles its own explicit ICU policy. */
  if (timezone) {
    errno = ENOTSUP;
    return -1;
  }
  struct timespec value;
  if (clock_gettime(CLOCK_REALTIME, &value))
    return -1;
  out->tv_sec = value.tv_sec;
  out->tv_usec = value.tv_nsec / 1000;
  return 0;
}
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
time_t timegm(struct tm *value) {
  time_t seconds = __tm_to_secs(value);
  struct tm normalized;
  if (!gmtime_r(&seconds, &normalized))
    return (time_t)-1;
  *value = normalized;
  return seconds;
}
time_t mktime(struct tm *value) {
  /* The native C locale's local time is UTC, as in localtime_r above. */
  return timegm(value);
}
int usleep(unsigned microseconds) {
  struct timespec t = {microseconds / 1000000, (microseconds % 1000000) * 1000};
  return nanosleep(&t, NULL);
}
struct tm *gmtime(const time_t *value) {
  static _Thread_local struct tm result;
  return gmtime_r(value, &result);
}
double difftime(time_t end, time_t start) {
  return (double)end - (double)start;
}
/* Processor time of the process, when the native clock gives it; ISO C's
 * (clock_t)-1 when it does not. */
clock_t clock(void) {
  struct timespec t;
  if (clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t))
    return (clock_t)-1;
  return (clock_t)(t.tv_sec * CLOCKS_PER_SEC + t.tv_nsec / (1000000000 / CLOCKS_PER_SEC));
}
