#include <stdarg.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define NANOPRINTF_USE_ALT_FORM_FLAG 1
#define NANOPRINTF_USE_FIELD_WIDTH_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_PRECISION_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_FLOAT_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_LARGE_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_SMALL_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_BINARY_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_WRITEBACK_FORMAT_SPECIFIERS 1
#define NANOPRINTF_USE_FLOAT_HEX_FORMAT_SPECIFIER 1
#define NANOPRINTF_USE_FLOAT_SCI_FORMAT_SPECIFIER 1
#define NANOPRINTF_USE_FLOAT_SHORTEST_FORMAT_SPECIFIER 1
#define NANOPRINTF_IMPLEMENTATION
#include "nanoprintf.h"
void dross_c_runtime_anchor(void) {}
int vsnprintf(char *out, size_t cap, const char *fmt, va_list ap) {
  return npf_vsnprintf(out, cap, fmt, ap);
}
int snprintf(char *out, size_t cap, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  int n = vsnprintf(out, cap, fmt, ap);
  va_end(ap);
  return n;
}
int vsprintf(char *out, const char *fmt, va_list ap) {
  return vsnprintf(out, (size_t)-1, fmt, ap);
}
int sprintf(char *out, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  int n = vsprintf(out, fmt, ap);
  va_end(ap);
  return n;
}
int vfprintf(FILE *stream, const char *fmt, va_list ap) {
  char local[512];
  va_list copy;
  va_copy(copy, ap);
  int n = vsnprintf(local, sizeof(local), fmt, copy);
  va_end(copy);
  if (n < 0)
    return n;
  char *p = local;
  if ((size_t)n >= sizeof(local)) {
    p = malloc((size_t)n + 1);
    if (!p)
      return -1;
    vsnprintf(p, (size_t)n + 1, fmt, ap);
  }
  size_t wrote = fwrite(p, 1, (size_t)n, stream);
  if (p != local)
    free(p);
  return wrote == (size_t)n ? n : -1;
}
int fprintf(FILE *stream, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  int n = vfprintf(stream, fmt, ap);
  va_end(ap);
  return n;
}
int vprintf(const char *fmt, va_list ap) { return vfprintf(stdout, fmt, ap); }
int printf(const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  int n = vprintf(fmt, ap);
  va_end(ap);
  return n;
}
int fputs(const char *text, FILE *stream) {
  size_t n = 0;
  while (text[n])
    n++;
  return fwrite(text, 1, n, stream) == n ? 0 : -1;
}
int puts(const char *text) {
  if (fputs(text, stdout) < 0)
    return -1;
  return fwrite("\n", 1, 1, stdout) == 1 ? 0 : -1;
}
int fputc(int ch, FILE *stream) {
  unsigned char c = ch;
  return fwrite(&c, 1, 1, stream) == 1 ? c : EOF;
}
int putchar(int ch) { return fputc(ch, stdout); }
int fgetc(FILE *stream) {
  unsigned char c;
  return fread(&c, 1, 1, stream) == 1 ? c : EOF;
}
char *fgets(char *output, int capacity, FILE *stream) {
  if (capacity <= 0)
    return NULL;
  int used = 0;
  while (used + 1 < capacity) {
    int ch = fgetc(stream);
    if (ch == EOF) {
      if (ferror(stream) || !used)
        return NULL;
      break;
    }
    output[used++] = (char)ch;
    if (ch == '\n')
      break;
  }
  output[used] = '\0';
  return output;
}
int getc(FILE *stream) { return fgetc(stream); }
int getchar(void) { return fgetc(stdin); }
void perror(const char *prefix) {
  int saved = errno;
  if (prefix && *prefix)
    fprintf(stderr, "%s: %s\n", prefix, strerror(saved));
  else
    fprintf(stderr, "%s\n", strerror(saved));
  errno = saved;
}
void __assert_fail(const char *test, const char *file, unsigned line,
                   const char *function) {
  fprintf(stderr, "C assertion failed: %s (%s:%u %s)\n", test, file, line,
          function);
  fflush(stderr);
  abort();
}
int vasprintf(char **out,const char *fmt,va_list ap) {
  va_list copy;va_copy(copy,ap);int n=vsnprintf(NULL,0,fmt,copy);va_end(copy);
  *out=NULL;if(n<0)return -1;
  char *p=malloc((size_t)n+1);if(!p)return -1;
  int result=vsnprintf(p,(size_t)n+1,fmt,ap);
  if(result<0){free(p);return -1;}*out=p;return result;
}
int asprintf(char **out,const char *fmt,...) {va_list ap;va_start(ap,fmt);int n=vasprintf(out,fmt,ap);va_end(ap);return n;}
