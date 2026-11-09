/* Actual Unixd Linux socket -> ONET v2 -> Netstack3 path, without a NIC. */
#include <arpa/inet.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#define CHECK(x) do { if (!(x)) { fprintf(stderr,"legacy-loopback: FAIL line=%d errno=%d\n",__LINE__,errno); return 1; } } while (0)
#ifndef DROSS_SOURCE_SHA
#define DROSS_SOURCE_SHA "UNSTAMPED"
#endif
int main(void) {
    printf("legacy-loopback: source=%s\n",DROSS_SOURCE_SHA);
    int a=socket(AF_INET,SOCK_DGRAM,0),b=socket(AF_INET,SOCK_DGRAM,0);
    CHECK(a>=0 && b>=0);
    struct timeval timeout={2,0};
    CHECK(setsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof timeout)==0);
    CHECK(setsockopt(b,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof timeout)==0);
    struct sockaddr_in aa={.sin_family=AF_INET},ba={.sin_family=AF_INET};
    aa.sin_addr.s_addr=htonl(INADDR_LOOPBACK); /* Quake binds its server to ANY. */
    CHECK(bind(a,(struct sockaddr*)&aa,sizeof aa)==0);
    CHECK(bind(b,(struct sockaddr*)&ba,sizeof ba)==0);
    socklen_t n=sizeof aa;CHECK(getsockname(a,(struct sockaddr*)&aa,&n)==0 && n==sizeof aa);
    n=sizeof ba;CHECK(getsockname(b,(struct sockaddr*)&ba,&n)==0 && ba.sin_port!=0);
    ba.sin_addr.s_addr=htonl(INADDR_LOOPBACK);
    const char payload[]="ONET\0offline\xff";char got[64];struct sockaddr_in from;
    CHECK(sendto(a,payload,sizeof payload,0,(struct sockaddr*)&ba,sizeof ba)==sizeof payload);
    n=sizeof from;CHECK(recvfrom(b,got,sizeof got,0,(struct sockaddr*)&from,&n)==sizeof payload);
    CHECK(memcmp(got,payload,sizeof payload)==0 && from.sin_port==aa.sin_port && from.sin_addr.s_addr==htonl(INADDR_LOOPBACK));
    CHECK(sendto(b,payload,sizeof payload,0,(struct sockaddr*)&from,sizeof from)==sizeof payload);
    CHECK(recvfrom(a,got,sizeof got,0,0,0)==sizeof payload && memcmp(got,payload,sizeof payload)==0);
    struct sockaddr_in outside={.sin_family=AF_INET,.sin_port=htons(26000)};
    CHECK(inet_pton(AF_INET,"192.0.2.99",&outside.sin_addr)==1);
    CHECK(sendto(a,payload,sizeof payload,0,(struct sockaddr*)&outside,sizeof outside)==-1 && errno==ENETUNREACH);
    CHECK(close(a)==0 && close(b)==0);
    puts("legacy-loopback: PASS UDP bidirectional ANY-bind exact packets no-external-route closed");
    return 0;
}
