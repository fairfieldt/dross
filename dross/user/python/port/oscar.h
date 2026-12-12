// What the Rust program provides to the port, and module oscar. No floats cross here: Rust on this target passes them
// differently from C.
#ifndef OSCAR_H
#define OSCAR_H
#include <stddef.h>
#include <stdint.h>

void oscar_console_write(const char *text, size_t length);
// The next byte of input; -1 at its end.
int oscar_console_read(void);
void oscar_sleep_ms(uint64_t ms);
void oscar_fatal(const char *message) __attribute__((noreturn));

// 0 nothing there, 1 a file, 2 a directory.
int oscar_file_kind(const char *path);
// A whole file, or NULL with an error for oscar_error_text; give it back with oscar_free_all.
char *oscar_read_all(const char *path, size_t *length, int *error);
void oscar_free_all(char *text, size_t length);
// 0 on success; otherwise an error from oscar_error_text.
int oscar_write_all(const char *path, const char *text, size_t length);
int oscar_remove(const char *path);
int oscar_make_directory(const char *path);
// Calls back once per entry.
int oscar_list(const char *path, void (*entry)(void *context, const char *name, size_t length, int is_directory), void *context);
const char *oscar_error_text(int error);

// How many more bytes the heap may grow by (a 32-bit machine's; mpconfigport.h). oscar_heap_grow gives an area or NULL,
// and oscar_heap_shrink takes back one it gave.
size_t oscar_heap_room(void);

#endif
