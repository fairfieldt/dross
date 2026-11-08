/* SPDX-License-Identifier: MIT */
/* Bounded RAM kernel-log export. No disk, device, auth or boot operation. */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#ifndef DROSS_SOURCE
#error exact source required
#endif
static long long now_ms(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return -1;
    return (long long)t.tv_sec*1000+t.tv_nsec/1000000;
}
static int ready(int fd,short events,long long deadline) {
    for (;;) {
        long long left=deadline-now_ms();if (left<=0) {errno=ETIMEDOUT;return -1;}
        struct pollfd p={.fd=fd,.events=events};int n=poll(&p,1,(int)left);
        if (n<0&&errno==EINTR)continue;
        if (n<=0){if (!n)errno=ETIMEDOUT;return -1;}
        if (p.revents&(events|POLLERR|POLLHUP)) return 0;
    }
}
static int send_all(int fd,const void *bytes,size_t n,long long deadline) {
    const char *b=bytes;
    while(n) {
        if(ready(fd,POLLOUT,deadline))return -1;
        ssize_t sent=send(fd,b,n,MSG_NOSIGNAL);
        if(sent<0&&(errno==EAGAIN||errno==EINTR))continue;
        if(sent<=0)return -1;
        b+=sent;n-=(size_t)sent;
    }
    return 0;
}
/* Carrier/route/listener startup can lag the ready capability. Each retry
 * owns a new socket, and all attempts share the existing8s export deadline. */
static int connect_bounded(const struct sockaddr_in *addr,long long deadline,
                           int *stage,unsigned *attempts) {
    for (;;) {
        long long current=now_ms();if(current<0){errno=EIO;return -1;}
        if(current>=deadline){errno=ETIMEDOUT;return -1;}
        *stage=4;++*attempts;
        int fd=socket(AF_INET,SOCK_STREAM|SOCK_NONBLOCK|SOCK_CLOEXEC,0);
        if(fd<0)return -1;
        *stage=5;int error=0;
        if(connect(fd,(const struct sockaddr*)addr,sizeof(*addr))<0) {
            error=errno;
            if(error==EINPROGRESS) {
                if(ready(fd,POLLOUT,deadline))error=errno;
                else {
                    socklen_t size=sizeof(error);
                    if(getsockopt(fd,SOL_SOCKET,SO_ERROR,&error,&size))error=errno;
                }
            }
        }
        if(!error)return fd;
        close(fd);
        if(error!=ENETUNREACH&&error!=ENETDOWN&&error!=EHOSTUNREACH&&error!=ECONNREFUSED){errno=error;return -1;}
        current=now_ms();if(current<0){errno=EIO;return -1;}
        long long left=deadline-current;if(left<=0){errno=ETIMEDOUT;return -1;}
        (void)poll(NULL,0,(int)(left<100?left:100));
    }
}
int main(int argc,char **argv) {
    if(argc!=4||strlen(argv[3])>80)return 2;
    char *last;long port=strtol(argv[2],&last,10);
    if(*last||port<1024||port>65535)return 2;
    struct sockaddr_in addr={.sin_family=AF_INET,.sin_port=htons((unsigned short)port)};
    if(inet_pton(AF_INET,argv[1],&addr.sin_addr)!=1)return 2;
    long long start=now_ms(),deadline=start+8000;if(start<0)return 3;
    int code=4,log=-1;unsigned attempts=0;
    int sock=connect_bounded(&addr,deadline,&code,&attempts);
    if(sock<0)goto done;
    code=6;char marker[128];int n=snprintf(marker,sizeof(marker),"SDLOG_BEGIN %s\n",argv[3]);
    if(n<=0||n>=(int)sizeof(marker)||send_all(sock,marker,(size_t)n,deadline))goto done;
    log=open("/dev/kmsg",O_RDONLY|O_NONBLOCK|O_CLOEXEC);if(log<0)goto done;
    code=7;char bytes[8192];size_t total=0;
    for(;;) {
        if(now_ms()>=deadline)goto done;
        ssize_t got=read(log,bytes,sizeof(bytes));
        if(got<0&&errno==EINTR)continue;
        if(got<0&&errno==EAGAIN)break;
        if(got<=0||total+(size_t)got>256*1024)goto done;
        if(send_all(sock,bytes,(size_t)got,deadline))goto done;
        total+=(size_t)got;
    }
    code=8;n=snprintf(marker,sizeof(marker),"SDLOG_END %s\n",argv[3]);
    if(n<=0||n>=(int)sizeof(marker)||send_all(sock,marker,(size_t)n,deadline))goto done;
    code=9;n=snprintf(marker,sizeof(marker),"SDLOG_ACK %s\n",argv[3]);
    size_t at=0;
    while(at<(size_t)n) {
        if(ready(sock,POLLIN,deadline))goto done;
        ssize_t got=recv(sock,bytes+at,(size_t)n-at,0);
        if(got<0&&(errno==EAGAIN||errno==EINTR))continue;
        if(got<=0)goto done;
        at+=(size_t)got;
    }
    if(memcmp(marker,bytes,(size_t)n))goto done;
    fprintf(stderr,"sd-log-export: source=%s bytes=%zu ACK PASS connect_attempts=%u\n",DROSS_SOURCE,total,attempts);code=0;
done:
    if(log>=0)close(log);if(sock>=0)close(sock);
    if(code)fprintf(stderr,"sd-log-export: source=%s failed stage=%d errno=%d connect_attempts=%u\n",DROSS_SOURCE,code,errno,attempts);
    return code;
}
