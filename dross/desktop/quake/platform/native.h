/*
 * Included first in every C file of the native build (build.rs, __dross__). The native C runtime's streams are files below
 * a `files` capability, which this program doesn't have: its data comes as read-only Memory the launcher grants it. These
 * names send the engine's reads to native.c, which serves the granted files and passes every other stream to the runtime.
 */
#ifndef OSCAR_QUAKE_NATIVE_H
#define OSCAR_QUAKE_NATIVE_H
#include <pthread.h>
#include <stdio.h>
#include <sys/types.h>

/* The runtime sets a thread's stack size but doesn't report it. */
int pthread_attr_getstacksize (const pthread_attr_t *attr, size_t *size);

FILE *oq_fopen (const char *path, const char *mode);
FILE *oq_freopen (const char *path, const char *mode, FILE *stream);
int oq_fclose (FILE *stream);
size_t oq_fread (void *out, size_t size, size_t count, FILE *stream);
int oq_fseek (FILE *stream, long offset, int whence);
int oq_fseeko (FILE *stream, off_t offset, int whence);
long oq_ftell (FILE *stream);
off_t oq_ftello (FILE *stream);
int oq_fgetc (FILE *stream);
char *oq_fgets (char *out, int size, FILE *stream);
ssize_t oq_getline (char **line, size_t *capacity, FILE *stream);
int oq_ungetc (int c, FILE *stream);
int oq_feof (FILE *stream);
int oq_ferror (FILE *stream);
void oq_clearerr (FILE *stream);
int oq_fileno (FILE *stream);
int oq_fscanf (FILE *stream, const char *format, ...);
int oq_setvbuf (FILE *stream, char *buffer, int mode, size_t size);

#define fopen oq_fopen
#define freopen oq_freopen
#define fclose oq_fclose
#define fread oq_fread
#define fseek oq_fseek
#define fseeko oq_fseeko
#define ftell oq_ftell
#define ftello oq_ftello
#define fgetc oq_fgetc
#define getc oq_fgetc
#define fgets oq_fgets
#define getline oq_getline
#define ungetc oq_ungetc
#define feof oq_feof
#define ferror oq_ferror
#define clearerr oq_clearerr
#define fileno oq_fileno
#define fscanf oq_fscanf
#define setvbuf oq_setvbuf
#endif
