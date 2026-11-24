#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
struct LadybirdDrossEvent {
    uint64_t subscription, key, observed;
};
int64_t ladybird_dross_queue_create(void);
int ladybird_dross_handle_close(uint32_t);
int64_t ladybird_dross_handle_duplicate(uint32_t);
int ladybird_dross_channel_pair(uint32_t*, uint32_t*);
int64_t ladybird_dross_file_export(int);
int ladybird_dross_file_import(uint32_t, uint32_t);
intptr_t ladybird_dross_file_pread(int, unsigned char*, size_t, uint64_t);
intptr_t ladybird_dross_realpath(unsigned char const*, size_t, unsigned char*,
    size_t);
int64_t ladybird_dross_directory_open(int);
int ladybird_dross_disk_space(unsigned char const*, size_t, uint64_t*, uint64_t*);
int ladybird_dross_directory_next(void*, unsigned char const**, uint32_t*,
    uint64_t*);
void ladybird_dross_directory_close(void*);
int64_t ladybird_dross_take_startup_transport(void);
intptr_t ladybird_dross_stream_read(uint32_t, unsigned char*, size_t);
intptr_t ladybird_dross_stream_write(uint32_t, unsigned char const*, size_t);
int64_t ladybird_dross_subscribe(uint32_t, uint32_t, uint64_t, uint64_t);
int ladybird_dross_cancel(uint32_t, uint64_t);
int ladybird_dross_post(uint32_t);
int ladybird_dross_event_wait(uint32_t, uint64_t const*, size_t,
    struct LadybirdDrossEvent*, size_t, uint64_t);
uint64_t ladybird_dross_clock(void);
int64_t ladybird_dross_memory_create(size_t);
int64_t ladybird_dross_memory_size(uint32_t);
// Borrow the source; return an owned Memory capability with no WRITE right.
int64_t ladybird_dross_memory_duplicate_readonly(uint32_t);
int64_t ladybird_dross_memory_map(uint32_t, size_t);
int64_t ladybird_dross_memory_map_readonly(uint32_t, uint64_t, size_t);
int ladybird_dross_memory_unmap(void*, size_t);
#ifdef __cplusplus
}
#endif
