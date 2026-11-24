#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct LadybirdNativeTransport LadybirdNativeTransport;
// Every descriptor below is a bit-preserved native u32 capability, never a
// Core file-registry index. Adoption/posting always consumes handed ownership.
LadybirdNativeTransport* ladybird_ipc_native_adopt(uint32_t channel);
LadybirdNativeTransport* ladybird_ipc_native_pair(uint32_t* remote_channel);
void ladybird_ipc_native_destroy(LadybirdNativeTransport*);
bool ladybird_ipc_native_open(LadybirdNativeTransport const*);
// True only once receive IO ended and every earlier complete message was taken.
bool ladybird_ipc_native_eof(LadybirdNativeTransport const*);
bool ladybird_ipc_native_post(LadybirdNativeTransport const*, uint8_t const*, size_t, uint32_t const*, size_t);
void ladybird_ipc_native_flush(LadybirdNativeTransport const*);
void ladybird_ipc_native_close(LadybirdNativeTransport const*, bool flush);
// Borrowed native readable channel for Core's event loop, valid until destroy.
uint32_t ladybird_ipc_native_notification(LadybirdNativeTransport const*);
void ladybird_ipc_native_wait(LadybirdNativeTransport const*, uint64_t deadline_ns);
void ladybird_ipc_native_interrupt(LadybirdNativeTransport const*);
// Callback owns all received capabilities; payload bytes last for this call.
// receive returns true for exactly one message; false means no message queued.
// Query eof separately after draining, since an empty live queue is not EOF.
typedef void (*LadybirdNativeMessage)(void*, uint8_t const*, size_t, uint32_t const*, size_t);
bool ladybird_ipc_native_receive(LadybirdNativeTransport const*, void*, LadybirdNativeMessage);
// Drain into the caller's queue until every frame already queued in the kernel
// at this call has been parsed. The callback transfers the same ownership as receive.
void ladybird_ipc_native_synchronize(LadybirdNativeTransport const*, void*, LadybirdNativeMessage);
// Observer runs on IO thread and may interrupt waiting; it must not destroy or
// close the transport. Replacing/removing it waits for the old callback to end.
typedef void (*LadybirdNativeObserver)(void*, uint8_t const*, size_t);
void ladybird_ipc_native_observe(LadybirdNativeTransport const*, void*, LadybirdNativeObserver);
bool ladybird_ipc_native_release(LadybirdNativeTransport const*, uint32_t* channel);
#ifdef __cplusplus
}
#endif
