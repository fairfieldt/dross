/* Bound backpressure independently of a test peer's short wall-clock deadline. */
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>
static double seconds(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+t.tv_nsec/1e9;}
int main(void){
 alarm(90);int fd[2];if(socketpair(AF_UNIX,SOCK_STREAM,0,fd))return 1;
 char bytes[512];memset(bytes,'a',sizeof bytes);struct iovec iov={bytes,sizeof bytes};struct msghdr msg={.msg_iov=&iov,.msg_iovlen=1};
 size_t total=0;double start=seconds();ssize_t n;
 while((n=sendmsg(fd[0],&msg,MSG_DONTWAIT))>0)total+=(size_t)n;
 double elapsed=seconds()-start;int error=errno;
 printf("socket-fill: bytes=%zu seconds=%.6f result=%ld errno=%d\n",total,elapsed,(long)n,error);
 if(n!=-1 || error!=EAGAIN || total==0)return 2;
 if(recv(fd[1],bytes,sizeof bytes,0)!=(ssize_t)sizeof bytes || sendmsg(fd[0],&msg,MSG_DONTWAIT)!=(ssize_t)sizeof bytes)return 3;
 struct timeval limit={.tv_usec=30000};if(setsockopt(fd[0],SOL_SOCKET,SO_SNDTIMEO,&limit,sizeof limit))return 4;
 start=seconds();errno=0;n=sendmsg(fd[0],&msg,0);elapsed=seconds()-start;error=errno;
 printf("socket-fill: timeout seconds=%.6f result=%ld errno=%d\n",elapsed,(long)n,error);
 if(n!=-1 || error!=EAGAIN || elapsed<0.02 || elapsed>2)return 5;
 close(fd[0]);close(fd[1]);alarm(0);puts("socket-fill: all checks passed");return 0;
}
