#pragma once
#include <sys/types.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <netdb.h>
#include <poll.h>
#include <sys/select.h>
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
int ladybird_curl_socket(int,int,int);
int ladybird_curl_connect(int,struct sockaddr const*,socklen_t);
int ladybird_curl_bind(int,struct sockaddr const*,socklen_t);
int ladybird_curl_listen(int,int);
int ladybird_curl_accept(int,struct sockaddr*,socklen_t*);
int ladybird_curl_getsockname(int,struct sockaddr*,socklen_t*);
int ladybird_curl_getpeername(int,struct sockaddr*,socklen_t*);
int ladybird_curl_getsockopt(int,int,int,void*,socklen_t*);
int ladybird_curl_setsockopt(int,int,int,void const*,socklen_t);
ssize_t ladybird_curl_recv(int,void*,size_t,int);
ssize_t ladybird_curl_send(int,void const*,size_t,int);
ssize_t ladybird_curl_recvfrom(int,void*,size_t,int,struct sockaddr*,socklen_t*);
ssize_t ladybird_curl_sendto(int,void const*,size_t,int,struct sockaddr const*,socklen_t);
int ladybird_curl_close(int);
int ladybird_curl_poll(struct pollfd*,nfds_t,int);
int ladybird_curl_select(int,fd_set*,fd_set*,fd_set*,struct timeval*);
int ladybird_curl_getaddrinfo(char const*,char const*,struct addrinfo const*,struct addrinfo**);
void ladybird_curl_freeaddrinfo(struct addrinfo*);
int ladybird_curl_nonblock(int,int);
int ladybird_curl_shutdown(int,int);
#ifndef LADYBIRD_CURL_IMPLEMENTATION
#define socket ladybird_curl_socket
#define connect ladybird_curl_connect
#define bind ladybird_curl_bind
#define listen ladybird_curl_listen
#define accept ladybird_curl_accept
#define getsockname ladybird_curl_getsockname
#define getpeername ladybird_curl_getpeername
#define getsockopt ladybird_curl_getsockopt
#define setsockopt ladybird_curl_setsockopt
#define recv ladybird_curl_recv
#define send ladybird_curl_send
#define recvfrom ladybird_curl_recvfrom
#define sendto ladybird_curl_sendto
#define poll ladybird_curl_poll
#define select ladybird_curl_select
#define getaddrinfo ladybird_curl_getaddrinfo
#define freeaddrinfo ladybird_curl_freeaddrinfo
#define shutdown ladybird_curl_shutdown
#undef sclose
#define sclose ladybird_curl_close
#endif
struct x509_store_st;
int ladybird_curl_load_certificates(struct x509_store_st*,char const*);
