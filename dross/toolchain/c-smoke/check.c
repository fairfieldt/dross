#include <ctype.h>
#include <errno.h>
#include <limits.h>
#include <locale.h>
#include <pthread.h>
#include <setjmp.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#define CHECK(x)                                                               \
  do {                                                                         \
    if (!(x)) {                                                                \
      fprintf(stderr, "C runtime check failed at %d: %s\n", __LINE__, #x);     \
      return (void *)(uintptr_t)__LINE__;                                      \
    }                                                                          \
  } while (0)
void c_set_errno(void) {
  errno = EACCES;
}

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t wake = PTHREAD_COND_INITIALIZER;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static unsigned total, ready, once_count;
static __thread int local = 17;
static pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
static pthread_barrier_t barrier;
static pthread_key_t key;
static _Atomic unsigned destructors;
static unsigned pair_a, pair_b = 0x12345678, rounds[4];
static void destructor(void *p) {
  if (p == (void *)1)
    atomic_fetch_add(&destructors, 1);
}

static void init(void) { once_count++; }
static void *worker(void *arg) {
  uintptr_t n = (uintptr_t)arg;
  CHECK(local == 17);
  local = (int)n;
  CHECK(pthread_once(&once, init) == 0);
  CHECK(pthread_mutex_lock(&lock) == 0);
  ready++;
  pthread_cond_broadcast(&wake);
  pthread_mutex_unlock(&lock);
  for (unsigned i = 0; i < 4000; i++) {
    pthread_mutex_lock(&lock);
    total++;
    pthread_mutex_unlock(&lock);
  }
  CHECK(local == (int)n);
  CHECK(pthread_setspecific(key, (void *)1) == 0);
  for (unsigned i = 0; i < 32; i++) {
    pthread_rwlock_wrlock(&rw);
    pair_a++;
    pair_b = pair_a ^ 0x12345678;
    pthread_rwlock_unlock(&rw);
    pthread_rwlock_rdlock(&rw);
    CHECK(pair_b == (pair_a ^ 0x12345678));
    pthread_rwlock_unlock(&rw);
    rounds[n - 1] = i;
    int b = pthread_barrier_wait(&barrier);
    CHECK(b == 0 || b == PTHREAD_BARRIER_SERIAL_THREAD);
    for (int j = 0; j < 4; j++)
      CHECK(rounds[j] == i);
    pthread_barrier_wait(&barrier);
  }
  if (n == 3)
    pthread_exit((void *)0x1234);
  return (void *)0x1234;
}
int c_runtime_check(void) {
  extern int dross_c_numbers_check(void);
  int numbers = dross_c_numbers_check();
  if (numbers) {
    fprintf(stderr, "C numeric runtime check failed at line %d\n", numbers);
    return 30;
  }
  char *p = calloc(128, 2);
  if (!p)
    return 1;
  for (int i = 0; i < 256; i++)
    if (p[i])
      return 2;
  p[13] = 42;
  p = realloc(p, 1024);
  if (!p || p[13] != 42)
    return 3;
  free(p);
  if (aligned_alloc(3, 6) != 0 || errno != EINVAL)
    return 22;
  void *aligned = 0;
  if (posix_memalign(&aligned, 4096, 33) || ((uintptr_t)aligned & 4095))
    return 4;
  free(aligned);
  char text[64];
  int n = snprintf(text, sizeof(text), "%08x %lld %.2f %s", 0xab,
                   -1234567890123ll, 1.25, "ok");
  if (n != 31 || strcmp(text, "000000ab -1234567890123 1.25 ok"))
    return 5;
  if (pthread_barrier_init(&barrier, 0, 4) ||
      pthread_key_create(&key, destructor))
    return 20;
  snprintf(text, sizeof(text), "%#llx %lu %s", 0xfeedbeefULL, 123UL, "ok");
  if (strcmp(text, "0xfeedbeef 123 ok"))
    return 23;
  unsigned long long hex = 0;
  unsigned long integer = 0;
  double real = 0;
  char word[3] = {0};
  if (sscanf("0xfeedbeef 123 1.25 ok", "%llx %lu %lf %2s", &hex, &integer,
             &real, word) != 4 ||
      hex != 0xfeedbeefULL || integer != 123 || real != 1.25 ||
      strcmp(word, "ok"))
    return 24;
  char *end = 0;
  errno = 0;
  if (strtoll("-9223372036854775808!", &end, 10) !=
          (-9223372036854775807LL - 1) ||
      *end != '!' || errno)
    return 25;
  errno = 0;
  if (strtoull("18446744073709551616!", &end, 10) != ~0ULL || *end != '!' ||
      errno != ERANGE)
    return 26;
  char *allocated = 0;
  if (asprintf(&allocated, "%#llx %s", hex, word) != 13 ||
      strcmp(allocated, "0xfeedbeef ok"))
    return 27;
  free(allocated);
  time_t epoch = 0;
  struct tm utc;
  char date[64];
  if (!localtime_r(&epoch, &utc) ||
      strftime(date, sizeof(date), "%Y.%m.%d_%H.%M.%S %a %Z", &utc) != 27 ||
      strcmp(date, "1970.01.01_00.00.00 Thu UTC"))
    return 28;
  jmp_buf jump;
  volatile int jumped = 0;
  int value = setjmp(jump);
  if (!jumped) {
    jumped = 1;
    longjmp(jump, 42);
  }
  if (value != 42 || jumped != 1)
    return 29;
  pthread_t threads[4];
  for (uintptr_t i = 0; i < 4; i++)
    if (pthread_create(&threads[i], 0, worker, (void *)(i + 1)))
      return 6;
  pthread_mutex_lock(&lock);
  while (ready != 4)
    pthread_cond_wait(&wake, &lock);
  pthread_mutex_unlock(&lock);
  for (int i = 0; i < 4; i++) {
    void *result = 0;
    if (pthread_join(threads[i], &result) || result != (void *)0x1234)
      return 7;
  }
  if (total != 16000 || once_count != 1 || local != 17 || pair_a != 128 ||
      atomic_load(&destructors) != 4)
    return 8;
  if (pthread_barrier_destroy(&barrier) || pthread_rwlock_destroy(&rw) ||
      pthread_key_delete(key))
    return 21;
  pthread_mutex_lock(&lock);
  struct timespec t;
  clock_gettime(CLOCK_REALTIME, &t);
  t.tv_nsec += 10000000;
  if (t.tv_nsec >= 1000000000) {
    t.tv_sec++;
    t.tv_nsec -= 1000000000;
  }
  int r = pthread_cond_timedwait(&wake, &lock, &t);
  pthread_mutex_unlock(&lock);
  if (r != ETIMEDOUT)
    return 9;
  FILE *file = fopen("firmware.bin", "rb");
  if (!file)
    return 10;
  if (fseek(file, 0, SEEK_END) || ftell(file) != 8193 ||
      fseek(file, 0, SEEK_SET))
    return 11;
  for (int i = 0; i < 8193; i++) {
    int ch = fgetc(file);
    if (ch != (i & 255))
      return 12;
  }
  if (fgetc(file) != EOF || !feof(file))
    return 13;
  fclose(file);
  char *buffer = 0;
  size_t length = 0;
  FILE *mem = open_memstream(&buffer, &length);
  if (!mem)
    return 14;
  for (int i = 0; i < 5000; i++)
    if (fputc('a' + i % 26, mem) == EOF)
      return 15;
  if (fflush(mem) || length != 5000 || buffer[5000] != 0 ||
      buffer[4999] != 'a' + 4999 % 26)
    return 16;
  if (fseek(mem, 20, SEEK_SET) || fwrite("native", 1, 6, mem) != 6 ||
      fclose(mem) || length != 26 || memcmp(buffer + 20, "native", 6))
    return 17;
  free(buffer);
  mem = tmpfile();
  if (!mem || fwrite("abc", 1, 3, mem) != 3 || fseek(mem, 0, SEEK_SET))
    return 18;
  if (fread(text, 1, 8, mem) != 3 || !feof(mem) || memcmp(text, "abc", 3))
    return 19;
  fclose(mem);
  /* The C-locale, time and process functions that Lua (Stint's run_lua) links. */
  if (strcoll("apple", "banana") >= 0 || strcoll("b", "b") != 0)
    return 40;
  if (strcmp(localeconv()->decimal_point, ".") || localeconv()->int_frac_digits != CHAR_MAX)
    return 41;
  if (strcmp(setlocale(LC_ALL, NULL), "C") || strcmp(setlocale(LC_NUMERIC, ""), "C") ||
      setlocale(LC_ALL, "fr_FR.UTF-8") != NULL)
    return 42;
  time_t start = 0;
  struct tm *start_utc = gmtime(&start);
  if (!start_utc || start_utc->tm_year != 70 || start_utc->tm_mday != 1 || start_utc->tm_hour != 0)
    return 43;
  if (difftime(5, 2) != 3.0)
    return 44;
  if (system(NULL) != 0 || system("true") != -1 || errno != ENOSYS)
    return 45;
  if (tmpnam(NULL) != NULL)
    return 46;
  if (!iscntrl('\n') || iscntrl('a') || !ispunct('!') || ispunct('a') || ispunct(' '))
    return 47;
  clock_t ticks = clock();
  if (ticks != (clock_t)-1 && ticks < 0)
    return 48;
  return 0;
}
