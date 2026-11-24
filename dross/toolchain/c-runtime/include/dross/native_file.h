#ifndef DROSS_NATIVE_FILE_H
#define DROSS_NATIVE_FILE_H
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#ifdef __cplusplus
extern "C" {
#endif
#define DROSS_FILE_REGULAR 1u
#define DROSS_FILE_SEEKABLE 2u
#define DROSS_FILE_DIRECTORY 4u
struct dross_file_info {
    uint64_t size;
    uint32_t flags;
    uint32_t reserved;
};
/* Query the actual opened object. Memory streams are seekable, not regular;
 * console streams return ESPIPE. reserved is zero on success. */
int dross_file_get_info(FILE *, struct dross_file_info *);
/* Read the entire range at an absolute offset through the delegated file,
 * without changing its cursor or stdio EOF/error indicators. Zero-length reads
 * accept a null output. Failures clear a valid output, including partial reads.
 * Both calls return 0 on success or -1 with errno on failure. */
int dross_file_read_exact_at(FILE *, void *, size_t, uint64_t offset);
/* Directory iteration uses the process's delegated filesystem root. The name
 * returned by next remains valid until the next call or close. next returns
 * 1 for an entry, 0 at EOF, or -1 with errno on failure. */
void *dross_directory_open(const char *);
int dross_directory_next(void *, const char **);
void dross_directory_close(void *);
#ifdef __cplusplus
}
#endif
#endif
