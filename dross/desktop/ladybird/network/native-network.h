#ifndef LADYBIRD_NATIVE_NETWORK_H
#define LADYBIRD_NATIVE_NETWORK_H
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#ifdef __cplusplus
extern "C" {
#endif
// These IDs address native std socket descriptions, never raw capabilities or files.
struct LadybirdDrossAddress { uint16_t family, port; uint32_t scope; uint8_t bytes[16]; };
int ladybird_dross_socket_connect(struct LadybirdDrossAddress const*, bool datagram, bool nonblocking);
int ladybird_dross_socket_close(int);
int64_t ladybird_dross_socket_subscribe(uint32_t queue, int socket, uint64_t signals, uint64_t key);
int ladybird_dross_socket_wait(int, bool write, int timeout_ms);
int ladybird_dross_socket_blocking(int, bool);
int ladybird_dross_socket_timeout(int, uint64_t nanoseconds, bool write);
int ladybird_dross_socket_type(int);
intptr_t ladybird_dross_socket_read(int, uint8_t*, size_t, bool peek);
intptr_t ladybird_dross_socket_write(int, uint8_t const*, size_t);
intptr_t ladybird_dross_socket_pending(int);
int ladybird_dross_resolve(uint8_t const*, size_t, uint16_t family, void*, void(*)(void*,struct LadybirdDrossAddress const*));
bool ladybird_dross_ipv6_reachable(void);
#ifdef __cplusplus
}
#endif
#ifdef __cplusplus
extern "C" {
#endif
size_t ladybird_dross_ca_roots(uint8_t const**);
int ladybird_dross_socket_create(uint16_t,bool);
int ladybird_dross_socket_start(int,struct LadybirdDrossAddress const*);
int ladybird_dross_socket_bind(int,struct LadybirdDrossAddress const*);
int ladybird_dross_socket_listen(int);
int ladybird_dross_socket_accept(int,struct LadybirdDrossAddress*);
int ladybird_dross_socket_address(int,bool,struct LadybirdDrossAddress*);
int ladybird_dross_socket_option(int,int,uint32_t);
int ladybird_dross_socket_error(int);
int ladybird_dross_socket_shutdown(int,int);
intptr_t ladybird_dross_socket_receive_from(int,uint8_t*,size_t,bool,struct LadybirdDrossAddress*);
intptr_t ladybird_dross_socket_send_to(int,uint8_t const*,size_t,struct LadybirdDrossAddress const*);
int ladybird_dross_socket_wake_create(void);
int ladybird_dross_socket_wake(int,bool);
struct LadybirdDrossPoll {int32_t socket;uint16_t events,result;};
int ladybird_dross_socket_poll(struct LadybirdDrossPoll*,size_t,int);
#ifdef __cplusplus
}
#endif

#endif
