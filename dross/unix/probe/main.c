#define _GNU_SOURCE
#include <unistd.h>
#include <sys/wait.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
#include <signal.h>
#include <termios.h>
#include <sys/ioctl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <net/if.h>
#include <linux/if_tun.h>
#include <linux/netlink.h>
#include <linux/rtnetlink.h>
#include <spawn.h>
#include <sys/mman.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/file.h>
#include <sys/resource.h>
#include <sys/auxv.h>
#include <dirent.h>
#include <time.h>
#include <sched.h>
#include <pthread.h>
#include <stdatomic.h>
extern char **environ;
static int failures;
/* mmap with its six arguments: on 32-bit x86 SYS_mmap is the first one, which takes them in a structure. */
#ifdef SYS_mmap2
#define MMAP SYS_mmap2
#else
#define MMAP SYS_mmap
#endif
static int auxv_matches_stack(void) {
 /* Each entry is two words of the architecture's size. */
 unsigned long words[64];int fd=open("/proc/self/auxv",O_RDONLY);if(fd<0)return 0;
 ssize_t n=read(fd,words,sizeof words);close(fd);size_t count=(size_t)n/sizeof *words;
 if(n<(ssize_t)(2*sizeof *words)||n%(2*sizeof *words))return 0;
 for(size_t i=0;i<count;i+=2){
  if(!words[i])return i==count-2&&words[i+1]==0;
  if(getauxval(words[i])!=words[i+1])return 0;
 }
 return 0;
}
static void check(const char *name,int ok);
static int affinity_at(int cpu) {
 cpu_set_t mask;CPU_ZERO(&mask);
 int rc=sched_getaffinity(0,sizeof mask,&mask),at=sched_getcpu();
 int ok=rc==0&&CPU_COUNT(&mask)==1&&CPU_ISSET(cpu,&mask)&&at==cpu;
 if(!ok)printf("affinity detail: want %d got cpu %d count %d word %lx rc %d errno %d\n",cpu,at,CPU_COUNT(&mask),((unsigned long*)&mask)[0],rc,errno);
 return ok;
}
static void *affinity_inherit(void *arg) { return (void*)(intptr_t)!affinity_at((int)(intptr_t)arg); }
static _Atomic int affinity_tid,affinity_stop,affinity_seen;
static void *affinity_remote(void *arg) {
 (void)arg;atomic_store(&affinity_tid,(int)syscall(SYS_gettid));
 while(!atomic_load(&affinity_stop)){atomic_store(&affinity_seen,sched_getcpu());sched_yield();}
 return 0;
}
static void affinity_checks(void) {
 cpu_set_t saved,one,got;CPU_ZERO(&saved);
 int ok=sched_getaffinity(0,sizeof saved,&saved)==0&&CPU_COUNT(&saved)>0;
 check("affinity read",ok);if(!ok)return;
 CPU_ZERO(&one);errno=0;
 check("affinity rejects empty mask",sched_setaffinity(0,sizeof one,&one)==-1&&errno==EINVAL);
 check("affinity rejects short get",syscall(SYS_sched_getaffinity,0,1,&got)==-1&&errno==EINVAL);
 check("affinity rejects bad pointer",syscall(SYS_sched_setaffinity,0,sizeof one,(void*)1)==-1&&errno==EFAULT);
 check("affinity rejects missing thread",sched_getaffinity(0x7fffffff,sizeof got,&got)==-1&&errno==ESRCH);
 int last=-1,moved=1;
 for(int cpu=0;cpu<CPU_SETSIZE;cpu++)if(CPU_ISSET(cpu,&saved)){
  CPU_ZERO(&one);CPU_SET(cpu,&one);
  if(sched_setaffinity(0,sizeof one,&one)||!affinity_at(cpu))moved=0;last=cpu;
 }
 check("affinity moves to each allowed CPU",moved);
 int status=0;pid_t child=fork();
 if(!child){if(!affinity_at(last))_exit(1);char num[16];snprintf(num,sizeof num,"%d",last);execl("/bin/unix-probe","unix-probe","--check-affinity",num,(char*)0);_exit(2);}
 check("affinity survives fork and exec",child>0&&waitpid(child,&status,0)==child&&WIFEXITED(status)&&WEXITSTATUS(status)==0);
 pthread_t thread;void *answer=(void*)1;int made=pthread_create(&thread,0,affinity_inherit,(void*)(intptr_t)last);
 if(!made)pthread_join(thread,&answer);
 check("affinity inherited by new thread",!made&&answer==0);
 check("affinity restore",sched_setaffinity(0,sizeof saved,&saved)==0);
 atomic_store(&affinity_stop,0);atomic_store(&affinity_tid,0);atomic_store(&affinity_seen,-1);
 made=pthread_create(&thread,0,affinity_remote,0);int remote=!made;
 if(!made){
  for(int i=0;i<1000&&!atomic_load(&affinity_tid);i++)usleep(1000);
  int tid=atomic_load(&affinity_tid);remote&=tid>0;
  for(int cpu=0;cpu<CPU_SETSIZE&&remote;cpu++)if(CPU_ISSET(cpu,&saved)){
   CPU_ZERO(&one);CPU_SET(cpu,&one);atomic_store(&affinity_seen,-1);
   if(sched_setaffinity(tid,sizeof one,&one))remote=0;
   for(int i=0;i<1000&&atomic_load(&affinity_seen)!=cpu;i++)usleep(1000);
   remote&=atomic_load(&affinity_seen)==cpu;
  }
  atomic_store(&affinity_stop,1);pthread_join(thread,0);
 }
 check("affinity moves a running remote thread",remote);
}
static long elapsed_ms(struct timespec *start){struct timespec now;clock_gettime(CLOCK_MONOTONIC,&now);return (now.tv_sec-start->tv_sec)*1000+(now.tv_nsec-start->tv_nsec)/1000000;}
static void check(const char *name, int ok) { printf("unix: %s %s (errno %d)\n", ok ? "ok" : "FAIL", name, errno); if(!ok) failures++; }
static int run(const char *command) {
 pid_t p=fork(); if(p<0)return -1; if(!p){execl("/bin/sh","sh","-c",command,(char*)0);_exit(127);} int status; if(waitpid(p,&status,0)!=p)return -1; return WIFEXITED(status)?WEXITSTATUS(status):128+WTERMSIG(status);
}
static int run_timed(const char *command) {
 pid_t p=fork();if(p<0)return -1;
 if(!p){setpgid(0,0);execl("/bin/sh","sh","-c",command,(char*)0);_exit(127);}
 setpgid(p,p);int status;
 for(int i=0;i<5000;i++){
  pid_t got=waitpid(p,&status,WNOHANG);
  if(got==p)return WIFEXITED(status)?WEXITSTATUS(status):128+WTERMSIG(status);
  if(got<0&&errno!=EINTR)return -1;
  usleep(10000);
 }
 kill(-p,SIGKILL);while(waitpid(p,&status,0)<0&&errno==EINTR){}return -1;
}
static volatile sig_atomic_t got_signal;
static void handler(int n) { got_signal=n; }
// SO_RCVTIMEO and SO_SNDTIMEO on TCP sockets: a quiet socket gives up with EAGAIN, about on time.
static void socket_timeout_checks(void) {
 int l=socket(AF_INET,SOCK_STREAM,0),c=socket(AF_INET,SOCK_STREAM,0);
 struct sockaddr_in lo={.sin_family=AF_INET,.sin_port=htons(2347),.sin_addr={.s_addr=htonl(INADDR_LOOPBACK)}};
 int good=bind(l,(struct sockaddr*)&lo,sizeof(lo))==0&&listen(l,4)==0&&connect(c,(struct sockaddr*)&lo,sizeof(lo))==0;
 int a=good?accept(l,0,0):-1;
 check("TCP timeout setup",a>=0);
 struct timeval set={.tv_sec=0,.tv_usec=200000},got={0};socklen_t size=sizeof(got);
 check("SO_RCVTIMEO is kept",setsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&set,sizeof(set))==0&&getsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&got,&size)==0&&size==sizeof(got)&&got.tv_sec==0&&got.tv_usec==200000);
 char byte;struct timespec start;
 clock_gettime(CLOCK_MONOTONIC,&start);ssize_t n=recv(a,&byte,1,0);long took=elapsed_ms(&start);
 check("recv times out",n==-1&&errno==EAGAIN&&took>=150&&took<2000);
 clock_gettime(CLOCK_MONOTONIC,&start);n=read(a,&byte,1);took=elapsed_ms(&start);
 check("read times out",n==-1&&errno==EAGAIN&&took>=150&&took<2000);
 check("data before the timeout arrives",write(c,"x",1)==1&&recv(a,&byte,1,0)==1&&byte=='x');
 clock_gettime(CLOCK_MONOTONIC,&start);size=sizeof(set);setsockopt(l,SOL_SOCKET,SO_RCVTIMEO,&set,sizeof(set));
 int none=accept(l,0,0);took=elapsed_ms(&start);
 check("accept times out",none==-1&&errno==EAGAIN&&took>=150&&took<2000);
 struct timeval bad={.tv_sec=0,.tv_usec=1000000},off={0};
 check("a bad timeout is refused",setsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&bad,sizeof(bad))==-1&&errno==EDOM);
 check("a short option is refused",setsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&set,4)==-1&&errno==EINVAL);
 size=sizeof(got);check("zero clears it",setsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&off,sizeof(off))==0&&getsockopt(a,SOL_SOCKET,SO_RCVTIMEO,&got,&size)==0&&got.tv_sec==0&&got.tv_usec==0);
 close(a);close(c);close(l);
}
// flock: locks belong to the open file, so a second open contends and a dup doesn't.
static void flock_checks(void) {
 int a=open("/tmp/flock-test",O_CREAT|O_RDWR,0600),b=open("/tmp/flock-test",O_RDWR);
 check("flock takes a lock",a>=0&&b>=0&&flock(a,LOCK_EX|LOCK_NB)==0);
 check("flock refuses a second holder",flock(b,LOCK_EX|LOCK_NB)==-1&&errno==EWOULDBLOCK);
 check("flock refuses a shared lock during an exclusive one",flock(b,LOCK_SH|LOCK_NB)==-1&&errno==EWOULDBLOCK);
 int c=dup(a);check("a dup shares the lock",c>=0&&flock(c,LOCK_EX|LOCK_NB)==0);
 check("unlock lets another in",flock(a,LOCK_UN)==0&&flock(b,LOCK_EX|LOCK_NB)==0);
 check("the other side now waits",flock(a,LOCK_EX|LOCK_NB)==-1&&errno==EWOULDBLOCK);
 close(c);
 check("shared locks share",flock(b,LOCK_UN)==0&&flock(a,LOCK_SH|LOCK_NB)==0&&flock(b,LOCK_SH|LOCK_NB)==0);
 check("an exclusive lock waits for sharers",flock(b,LOCK_EX|LOCK_NB)==-1&&errno==EWOULDBLOCK);
 close(a);
 check("closing the last descriptor releases",flock(b,LOCK_EX|LOCK_NB)==0);
 a=open("/tmp/flock-test",O_RDWR);
 pid_t child=fork();
 if(!child){int ok=flock(a,LOCK_EX)==0;usleep(50000);_exit(ok?0:1);}
 usleep(10000);flock(b,LOCK_UN);
 int status=0;waitpid(child,&status,0);
 check("a blocked flock wakes, and a fork shares its parent's open file",WIFEXITED(status)&&WEXITSTATUS(status)==0&&flock(b,LOCK_EX|LOCK_NB)==-1&&errno==EWOULDBLOCK);
 check("a bad operation is refused",flock(a,99)==-1&&errno==EINVAL);
 check("a bad descriptor is refused",flock(-1,LOCK_EX)==-1&&errno==EBADF);
 close(a);close(b);unlink("/tmp/flock-test");
}
/* Sends a dump request and reads to its end. The count of messages of type `want` and whether `needle` was in one. */
static int netlink_dump(int s,int type,int want,const char *needle,int needle_length,int *found){
 struct{struct nlmsghdr h;struct rtgenmsg g;char pad[3];}request={.h={.nlmsg_len=sizeof(request),.nlmsg_type=type,.nlmsg_flags=NLM_F_REQUEST|NLM_F_DUMP,.nlmsg_seq=7},.g={.rtgen_family=AF_UNSPEC}};
 if(send(s,&request,sizeof(request),0)!=sizeof(request))return -1;
 int count=0;char buffer[4096];*found=0;
 for(;;){
  int n=recv(s,buffer,sizeof(buffer),0);if(n<=0)return -1;
  for(struct nlmsghdr *h=(void*)buffer;NLMSG_OK(h,(unsigned)n);h=NLMSG_NEXT(h,n)){
   if(h->nlmsg_seq!=7||h->nlmsg_type==NLMSG_ERROR)return -1;
   if(h->nlmsg_type==NLMSG_DONE)return count;
   if(h->nlmsg_type==want){count++;if(memmem(h,h->nlmsg_len,needle,needle_length))*found=1;}
  }
 }
}
/* What netd changes by itself is announced (netd/LINKS.md, opcode 10): eth1's address comes from a fake DHCP server
   whose lease keeps changing (unix/init, native-net-test mode=leases), so a socket subscribed now hears RTM_NEWADDR
   for it, with no change asked for through rtnetlink. A new lease comes about every 4 s (6 s leases, renewal at 3 s
   refused, about a second to the next): 8 s is twice that, and short enough that a missing notice fails here rather
   than holding up test.py's SSH start (it waits 30 s from boot, and dropbear starts after this). */
static void netlink_lease_checks(void){
 int s=socket(AF_NETLINK,SOCK_RAW|SOCK_CLOEXEC,NETLINK_ROUTE);
 struct sockaddr_nl group={.nl_family=AF_NETLINK,.nl_groups=RTMGRP_IPV4_IFADDR};
 int ok=s>=0&&bind(s,(struct sockaddr*)&group,sizeof(group))==0,added=0,removed=0;
 struct timespec start,now;clock_gettime(CLOCK_MONOTONIC,&start);
 char buffer[4096];
 while(ok&&!added){
  clock_gettime(CLOCK_MONOTONIC,&now);
  int left=8000-(int)((now.tv_sec-start.tv_sec)*1000+(now.tv_nsec-start.tv_nsec)/1000000);
  struct pollfd p={s,POLLIN,0};
  if(left<=0||poll(&p,1,left)!=1)break;
  int n=recv(s,buffer,sizeof buffer,0);if(n<=0)break;
  for(struct nlmsghdr *h=(void*)buffer;NLMSG_OK(h,(unsigned)n);h=NLMSG_NEXT(h,n)){
   struct ifaddrmsg *a=NLMSG_DATA(h);
   if(h->nlmsg_type==RTM_NEWADDR&&a->ifa_family==AF_INET&&a->ifa_index==3)added=1;
   if(h->nlmsg_type==RTM_DELADDR&&a->ifa_family==AF_INET&&a->ifa_index==3)removed=1;
  }
 }
 clock_gettime(CLOCK_MONOTONIC,&now);
 printf("netlink lease detail: added %d removed %d after %ld ms\n",added,removed,(long)((now.tv_sec-start.tv_sec)*1000+(now.tv_nsec-start.tv_nsec)/1000000));
 check("netlink announces an address netd gained by itself",ok&&added);
 if(s>=0)close(s);
}
static void netlink_checks(void){
 int s=socket(AF_NETLINK,SOCK_RAW|SOCK_CLOEXEC,NETLINK_ROUTE),found=0;
 struct sockaddr_nl name={.nl_family=AF_NETLINK};socklen_t length=sizeof(name);
 check("netlink socket",s>=0&&bind(s,(struct sockaddr*)&name,sizeof(name))==0&&getsockname(s,(struct sockaddr*)&name,&length)==0&&name.nl_family==AF_NETLINK);
 check("netlink lists links",netlink_dump(s,RTM_GETLINK,RTM_NEWLINK,"lo",3,&found)>=1&&found);
 const unsigned char loopback[]={127,0,0,1};
 check("netlink lists addresses",netlink_dump(s,RTM_GETADDR,RTM_NEWADDR,(const char*)loopback,4,&found)>=1&&found);
 char byte;check("netlink has nothing unasked",recv(s,&byte,1,MSG_DONTWAIT)==-1&&errno==EAGAIN);
 struct{struct nlmsghdr h;struct ifinfomsg i;}change={.h={.nlmsg_len=sizeof(change),.nlmsg_type=RTM_NEWLINK,.nlmsg_flags=NLM_F_REQUEST|NLM_F_ACK,.nlmsg_seq=8}};
 char reply[256];int got=send(s,&change,sizeof(change),0)==sizeof(change)?recv(s,reply,sizeof(reply),0):-1;
 check("netlink refuses a change to no link",got>=(int)sizeof(struct nlmsghdr)&&((struct nlmsghdr*)reply)->nlmsg_type==NLMSG_ERROR&&*(int*)NLMSG_DATA((struct nlmsghdr*)reply)==-ENODEV);
 change.i.ifi_index=1;change.i.ifi_change=IFF_UP;change.h.nlmsg_seq=9;
 got=send(s,&change,sizeof(change),0)==sizeof(change)?recv(s,reply,sizeof(reply),0):-1;
 check("netlink changes only added links",got>=(int)sizeof(struct nlmsghdr)&&((struct nlmsghdr*)reply)->nlmsg_type==NLMSG_ERROR&&*(int*)NLMSG_DATA((struct nlmsghdr*)reply)==-EOPNOTSUPP);
 const unsigned char any[4]={0};int found_route=0;
 check("netlink lists routes",netlink_dump(s,RTM_GETROUTE,RTM_NEWROUTE,(const char*)any,0,&found_route)>=0);
 close(s);
 s=socket(AF_NETLINK,SOCK_RAW,NETLINK_ROUTE);struct sockaddr_nl group={.nl_family=AF_NETLINK,.nl_groups=RTMGRP_LINK|RTMGRP_IPV4_RULE};
 socklen_t named=sizeof(group);
 check("netlink listens for changes",s>=0&&bind(s,(struct sockaddr*)&group,sizeof(group))==0&&getsockname(s,(struct sockaddr*)&group,&named)==0&&group.nl_groups==(RTMGRP_LINK|RTMGRP_IPV4_RULE));
 int member=RTNLGRP_IPV4_ROUTE;check("netlink joins a group",setsockopt(s,SOL_NETLINK,NETLINK_ADD_MEMBERSHIP,&member,sizeof member)==0);close(s);
 check("netlink is route only",socket(AF_NETLINK,SOCK_RAW,NETLINK_GENERIC)==-1&&errno==EPROTONOSUPPORT);
 netlink_lease_checks();
}
static void many_messages_checks(void){
 int a=socket(AF_INET,SOCK_DGRAM,0),b=socket(AF_INET,SOCK_DGRAM,0);
 struct sockaddr_in to={.sin_family=AF_INET,.sin_addr={.s_addr=htonl(INADDR_LOOPBACK)}};
 socklen_t length=sizeof(to);
 check("mmsg sockets",a>=0&&b>=0&&bind(b,(struct sockaddr*)&to,sizeof(to))==0&&getsockname(b,(struct sockaddr*)&to,&length)==0);
 char out[3][8]={"one","three","fives"};struct iovec oi[3];struct mmsghdr om[3];
 for(int i=0;i<3;i++){oi[i]=(struct iovec){out[i],strlen(out[i])};om[i]=(struct mmsghdr){.msg_hdr={.msg_name=&to,.msg_namelen=sizeof(to),.msg_iov=&oi[i],.msg_iovlen=1}};}
 check("sendmmsg sends all",sendmmsg(a,om,3,0)==3&&om[0].msg_len==3&&om[1].msg_len==5&&om[2].msg_len==5);
 char in[4][16];struct iovec ii[4];struct mmsghdr im[4];struct sockaddr_in from[4];
 for(int i=0;i<4;i++){ii[i]=(struct iovec){in[i],16};im[i]=(struct mmsghdr){.msg_hdr={.msg_name=&from[i],.msg_namelen=sizeof(from[i]),.msg_iov=&ii[i],.msg_iovlen=1}};}
 usleep(50000);
 int got=recvmmsg(b,im,4,MSG_WAITFORONE,0);
 check("recvmmsg stops when none are left",got==3);
 check("recvmmsg keeps each message",got==3&&im[0].msg_len==3&&!memcmp(in[0],"one",3)&&im[1].msg_len==5&&!memcmp(in[1],"three",5)&&im[2].msg_len==5&&!memcmp(in[2],"fives",5));
 check("recvmmsg says who from",got==3&&im[0].msg_hdr.msg_namelen==sizeof(from[0])&&from[0].sin_family==AF_INET);
 check("recvmmsg with nothing there",recvmmsg(b,im,4,MSG_DONTWAIT,0)==-1&&errno==EAGAIN);
 close(a);close(b);
}
static void splice_checks(void){
 int s=socket(AF_INET,SOCK_STREAM,0),p[2];
 check("splice refuses with EINVAL, which Go falls back on",s>=0&&pipe(p)==0&&splice(s,0,p[1],0,4096,SPLICE_F_NONBLOCK)==-1&&errno==EINVAL);
 close(s);close(p[0]);close(p[1]);
}
#include "tcp-info.c"
#include "write-counts.c"
#include "resolv.c"
static void network_checks(void) {
 netlink_checks();many_messages_checks();splice_checks();
 struct sockaddr_in address = {.sin_family=AF_INET, .sin_port=htons(2345), .sin_addr={.s_addr=htonl(INADDR_ANY)}};
 int first=socket(AF_INET,SOCK_STREAM,0),second=socket(AF_INET,SOCK_STREAM,0);
 int ok=first>=0&&second>=0&&bind(first,(struct sockaddr*)&address,sizeof(address))==0;
 ok&=bind(second,(struct sockaddr*)&address,sizeof(address))==-1&&errno==EADDRINUSE;
 check("exclusive TCP binds",ok);close(first);close(second);
 second=socket(AF_INET,SOCK_STREAM,0);address.sin_port=htons(0);
 socklen_t length=sizeof(address);ok=bind(second,(struct sockaddr*)&address,length)==0&&getsockname(second,(struct sockaddr*)&address,&length)==0&&ntohs(address.sin_port)>=49152;
 check("ephemeral TCP bind",ok);close(second);
 {/* Loopback: a client here reaches a server here, through 127.0.0.1, and both ways. */
  int l=socket(AF_INET,SOCK_STREAM,0),c=socket(AF_INET,SOCK_STREAM,0);
  struct sockaddr_in lo={.sin_family=AF_INET,.sin_port=htons(2346),.sin_addr={.s_addr=htonl(INADDR_LOOPBACK)}};
  int one=1,good=bind(l,(struct sockaddr*)&lo,sizeof(lo))==0&&listen(l,4)==0&&connect(c,(struct sockaddr*)&lo,sizeof(lo))==0;
  int a=good?accept(l,0,0):-1;char buf[8]={0};
  struct iovec bad_iov[2]={{0,SIZE_MAX},{0,1}};struct msghdr bad_msg={.msg_iov=bad_iov,.msg_iovlen=2};
  check("TCP recvmsg iovec overflow rejected",a>=0&&recvmsg(a,&bad_msg,MSG_DONTWAIT)==-1&&errno==EINVAL);
  bad_iov[0].iov_len=SIZE_MAX/2;
  check("TCP recvmsg iovec above ssize_t rejected",a>=0&&recvmsg(a,&bad_msg,MSG_DONTWAIT)==-1&&errno==EINVAL);
  struct iovec iov[3]={{0,0},{buf,2},{buf+2,2}};struct msghdr msg={.msg_iov=iov,.msg_iovlen=3};
  good=a>=0&&write(c,"ping",4)==4&&recvmsg(a,&msg,0)==4&&!memcmp(buf,"ping",4)&&write(a,"pong",4)==4&&read(c,buf,4)==4&&!memcmp(buf,"pong",4);
  (void)one;check("TCP over loopback",good);if(a>=0)close(a);close(c);close(l);}
 socket_timeout_checks();tcp_info_checks();write_count_checks();resolv_conf_checks();
 pid_t child=fork();if(!child){setgid(1000);setuid(1000);int fd=socket(AF_INET,SOCK_STREAM,0);address.sin_port=htons(22);_exit(fd>=0&&bind(fd,(struct sockaddr*)&address,sizeof(address))==-1&&errno==EACCES?0:1);}int status=0;waitpid(child,&status,0);
 check("privileged port permission",WIFEXITED(status)&&WEXITSTATUS(status)==0);
}
/* ICMP echo through netd: ping sockets for anyone, as iputils ping uses them, and raw ICMP sockets for root, as BusyBox
   ping uses them. Each set of steps runs in a child, which exits with 0 or the number of the step that failed. */
static unsigned icmp_sum(const unsigned char *b,int n){unsigned s=0;for(int i=0;i+1<n;i+=2)s+=b[i]<<8|b[i+1];if(n&1)s+=b[n-1]<<8;while(s>>16)s=(s&0xffff)+(s>>16);return ~s&0xffff;}
static int echo_request(unsigned char *m,int id,int seq,const char *data){int n=strlen(data);m[0]=8;m[1]=0;m[2]=m[3]=0;m[4]=id>>8;m[5]=id&255;m[6]=seq>>8;m[7]=seq&255;memcpy(m+8,data,n);unsigned c=icmp_sum(m,8+n);m[2]=c>>8;m[3]=c&255;return 8+n;}
/* Whom to ping: this machine, or with --ping ADDRESS another. */
static struct in_addr icmp_peer;
static struct sockaddr_in icmp_target(void){struct sockaddr_in a={.sin_family=AF_INET,.sin_addr=icmp_peer};return a;}
static void icmp_timeout(int s){struct timeval t={2,0};setsockopt(s,SOL_SOCKET,SO_RCVTIMEO,&t,sizeof t);}
/* An echo reply's ICMP message: type 0, the identifier, sequence and data, a good checksum. */
static int echo_reply_ok(const unsigned char *m,int n,int id,int seq,const char *data){int k=strlen(data);return n==8+k&&m[0]==0&&m[1]==0&&(m[4]<<8|m[5])==id&&(m[6]<<8|m[7])==seq&&!memcmp(m+8,data,k)&&icmp_sum(m,n)==0;}
static int ping_socket_steps(void){
 if(setgid(1000)||setuid(1000))return 1;
 struct sockaddr_in to=icmp_target(),me,from;socklen_t l;
 int s=socket(AF_INET,SOCK_DGRAM,IPPROTO_ICMP);if(s<0)return 2;icmp_timeout(s);
 /* The program's identifier is replaced by the socket's own, chosen at this first send. */
 unsigned char m[128],r[128];int n=echo_request(m,0x1234,1,"dross-ping");
 if(sendto(s,m,n,0,(struct sockaddr*)&to,sizeof to)!=n)return 3;
 l=sizeof me;if(getsockname(s,(struct sockaddr*)&me,&l)||!me.sin_port)return 4;
 l=sizeof from;int got=recvfrom(s,r,sizeof r,0,(struct sockaddr*)&from,&l);
 if(!echo_reply_ok(r,got,ntohs(me.sin_port),1,"dross-ping"))return 5;
 if(from.sin_family!=AF_INET||from.sin_addr.s_addr!=to.sin_addr.s_addr||from.sin_port)return 6;
 int type=0,protocol=0;l=sizeof type;getsockopt(s,SOL_SOCKET,SO_TYPE,&type,&l);l=sizeof protocol;getsockopt(s,SOL_SOCKET,SO_PROTOCOL,&protocol,&l);
 if(type!=SOCK_DGRAM||protocol!=IPPROTO_ICMP)return 7;
 /* Only echo requests. */
 unsigned char timestamp[20]={13};
 if(sendto(s,timestamp,sizeof timestamp,0,(struct sockaddr*)&to,sizeof to)!=-1||errno!=EINVAL)return 8;
 if(sendto(s,m,4,0,(struct sockaddr*)&to,sizeof to)!=-1||errno!=EINVAL)return 9;
 close(s);
 /* A chosen identifier, connected. */
 s=socket(AF_INET,SOCK_DGRAM,IPPROTO_ICMP);icmp_timeout(s);struct sockaddr_in id={.sin_family=AF_INET,.sin_port=htons(4321)};
 if(bind(s,(struct sockaddr*)&id,sizeof id))return 10;
 l=sizeof me;if(getsockname(s,(struct sockaddr*)&me,&l)||ntohs(me.sin_port)!=4321)return 11;
 if(connect(s,(struct sockaddr*)&to,sizeof to))return 12;
 n=echo_request(m,7,2,"connected");if(send(s,m,n,0)!=n)return 13;
 got=recv(s,r,sizeof r,0);if(!echo_reply_ok(r,got,4321,2,"connected"))return 14;
 if(recv(s,r,sizeof r,MSG_DONTWAIT)!=-1||errno!=EAGAIN)return 15;
 close(s);return 0;}
static int raw_socket_steps(void){
 struct sockaddr_in to=icmp_target(),from;socklen_t l;
 int s=socket(AF_INET,SOCK_RAW,IPPROTO_ICMP);if(s<0)return 1;icmp_timeout(s);
 /* As BusyBox ping: its own identifier, and an IPv4 header before each reply. */
 int id=getpid()&0xffff;unsigned char m[128],r[256];int n=echo_request(m,id,3,"dross-raw");
 if(sendto(s,m,n,0,(struct sockaddr*)&to,sizeof to)!=n)return 2;
 l=sizeof from;int got=recvfrom(s,r,sizeof r,0,(struct sockaddr*)&from,&l);
 if(got!=20+n)return 3;
 if(r[0]!=0x45||r[9]!=IPPROTO_ICMP||(r[2]<<8|r[3])!=got||!r[8]||icmp_sum(r,20))return 4;
 /* From whom it pinged, to this machine: itself if it pinged itself. */
 unsigned char none[4]={0};int self=icmp_peer.s_addr==htonl(INADDR_LOOPBACK);
 if(memcmp(r+12,&to.sin_addr,4)||(self?memcmp(r+16,&to.sin_addr,4):!memcmp(r+16,none,4))||from.sin_addr.s_addr!=to.sin_addr.s_addr)return 5;
 if(!echo_reply_ok(r+20,got-20,id,3,"dross-raw"))return 6;
 int type=0;l=sizeof type;getsockopt(s,SOL_SOCKET,SO_TYPE,&type,&l);if(type!=SOCK_RAW)return 7;
 unsigned char unreachable[8]={3,1};
 if(sendto(s,unreachable,8,0,(struct sockaddr*)&to,sizeof to)!=-1||errno!=EINVAL)return 8;
 close(s);return 0;}
static int raw_refused_steps(void){if(setgid(1000)||setuid(1000))return 1;return socket(AF_INET,SOCK_RAW,IPPROTO_ICMP)==-1&&errno==EPERM?0:2;}
static int forked(int (*steps)(void)){pid_t c=fork();if(!c)_exit(steps());int status=0;if(c<0||waitpid(c,&status,0)!=c||!WIFEXITED(status))return -1;return WEXITSTATUS(status);}
static int as_user(const char *command){pid_t c=fork();if(!c){if(setgid(1000)||setuid(1000))_exit(126);execl("/bin/sh","sh","-c",command,(char*)0);_exit(127);}int status=0;if(c<0||waitpid(c,&status,0)!=c)return -1;return WIFEXITED(status)?WEXITSTATUS(status):128+WTERMSIG(status);}
static void icmp_checks(void){
 if(!icmp_peer.s_addr)icmp_peer.s_addr=htonl(INADDR_LOOPBACK);
 char peer[16],command[256];inet_ntop(AF_INET,&icmp_peer,peer,sizeof peer);printf("unix: ICMP echo to %s\n",peer);
 int step=forked(ping_socket_steps);check("ping socket for a user: echo, identifier, connect, refusals",step==0);if(step)printf("unix: ping socket step %d\n",step);
 step=forked(raw_socket_steps);check("raw ICMP socket for root: echo reply with an IPv4 header",step==0);if(step)printf("unix: raw ICMP socket step %d\n",step);
 check("raw ICMP socket refused to a user",forked(raw_refused_steps)==0);
 if(access("/usr/bin/ping",X_OK)==0){
  snprintf(command,sizeof command,"out=$(/usr/bin/ping -c 3 %s 2>&1); s=$?; echo \"$out\" | sed 's/^/unix: ping: /'; test $s = 0 && echo \"$out\" | grep -q '3 packets received'",peer);
  check("BusyBox ping",run(command)==0);
  snprintf(command,sizeof command,"out=$(/usr/bin/ping -c 1 %s 2>&1); s=$?; echo \"$out\" | sed 's/^/unix: ping: /'; test $s != 0 && echo \"$out\" | grep -q 'permission denied'",peer);
  check("BusyBox ping needs root",as_user(command)==0);
 }else puts("unix: skip BusyBox ping: no /usr/bin/ping (ship.py --net-tools installs it)");
}
#include "tun.c"
#include "clock.c"
static void namespace_checks(void) {
 char path[64];int count;
 for(count=0;count<4096;count++){snprintf(path,sizeof(path),"/tmp/entry-%d",count);int fd=open(path,O_CREAT|O_WRONLY,0600);if(fd<0)break;close(fd);}
 int fd=open("/dev/ptmx",O_RDWR|O_NOCTTY);check("PTY namespace exhaustion returns an error",count<4096&&fd==-1&&errno==ENOSPC);if(fd>=0)close(fd);
 for(int i=0;i<count;i++){snprintf(path,sizeof(path),"/tmp/entry-%d",i);unlink(path);}
 fd=posix_openpt(O_RDWR|O_NOCTTY);check("PTY allocation recovers after namespace exhaustion",fd>=0);if(fd>=0)close(fd);
}
static void directory_checks(void) {
 mkdir("/tmp/many",0755);int made=1;char name[64];
 for(int i=0;i<300;i++){snprintf(name,sizeof(name),"/tmp/many/a-file-with-a-long-enough-name-%d",i);int f=open(name,O_CREAT|O_WRONLY,0600);made&=f>=0;close(f);}
 /* As rm -r does: what has been read is removed before reading on, and the rest must not be skipped. */
 DIR *d=opendir("/tmp/many");int seen=0;struct dirent *e;
 while(d&&(e=readdir(d))){if(e->d_name[0]=='.')continue;seen++;snprintf(name,sizeof(name),"/tmp/many/%.40s",e->d_name);unlink(name);}
 if(d)closedir(d);check("readdir while removing what it read",made&&seen==300&&rmdir("/tmp/many")==0);
}
static void fifo_checks(void) {
 const char *path="/tmp/fifo";char byte=0;
 check("mkfifo",mkfifo(path,0600)==0);struct stat st;check("a FIFO is one",stat(path,&st)==0&&S_ISFIFO(st.st_mode));
 check("mkfifo refuses a name in use",mkfifo(path,0600)==-1&&errno==EEXIST);
 check("no reader, no non-blocking writer",open(path,O_WRONLY|O_NONBLOCK)==-1&&errno==ENXIO);
 int r=open(path,O_RDONLY|O_NONBLOCK);check("no writer yet is the end",r>=0&&read(r,&byte,1)==0);
 int w=open(path,O_WRONLY);check("a writer finds the reader",w>=0&&write(w,"x",1)==1);
 check("the reader gets it",read(r,&byte,1)==1&&byte=='x');check("empty with a writer would block",read(r,&byte,1)==-1&&errno==EAGAIN);
 int r2=open(path,O_RDONLY);check("a second open is the same pipe",r2>=0&&write(w,"y",1)==1&&read(r2,&byte,1)==1&&byte=='y');
 close(w);check("the last writer's close is the end",read(r,&byte,1)==0);
 /* The writer stays until the reader has its byte. A reader opening after it had gone would wait for the next, on Linux too. */
 int hold[2];pipe(hold);pid_t child=fork();if(!child){close(hold[1]);alarm(20);int peer=open(path,O_WRONLY);int wrote=peer>=0&&write(peer,"z",1)==1;read(hold[0],&byte,1);_exit(wrote?0:1);}
 close(hold[0]);int blocked=open(path,O_RDONLY);int got=blocked>=0&&read(blocked,&byte,1)==1&&byte=='z';close(hold[1]);int status=0;waitpid(child,&status,0);check("a blocking open meets the other side",got&&WIFEXITED(status)&&WEXITSTATUS(status)==0);
 close(blocked);
 /* A writer that comes and goes ends the wait of a reader blocked in open, though none is left when it looks. */
 child=fork();if(!child){alarm(20);_exit(open(path,O_RDONLY)>=0?0:1);}usleep(100000);w=open(path,O_WRONLY);close(w);waitpid(child,&status,0);check("a writer that has gone still ends a blocked open",WIFEXITED(status)&&WEXITSTATUS(status)==0);
 close(r2);close(r);
 child=fork();if(!child){alarm(20);_exit(open(path,O_WRONLY)>=0?0:1);}usleep(100000);r=open(path,O_RDONLY);close(r);waitpid(child,&status,0);check("and a reader that has gone a blocked writer's",WIFEXITED(status)&&WEXITSTATUS(status)==0);
 /* Opens and closes at once must leave the pipe as the last of them says. */
 r=open(path,O_RDONLY|O_NONBLOCK);pid_t openers[4];for(int i=0;i<4;i++){openers[i]=fork();if(!openers[i]){for(int k=0;k<500;k++)close(open(path,O_WRONLY|O_NONBLOCK));_exit(0);}}
 for(int i=0;i<4;i++)waitpid(openers[i],&status,0);check("concurrent writers gone is the end",read(r,&byte,1)==0);
 w=open(path,O_WRONLY);check("and another is not",read(r,&byte,1)==-1&&errno==EAGAIN&&write(w,"x",1)==1&&read(r,&byte,1)==1);close(w);close(r);
 r=open(path,O_RDONLY|O_NONBLOCK);w=open(path,O_WRONLY);close(r);signal(SIGPIPE,SIG_IGN);check("no reader left is EPIPE",write(w,"x",1)==-1&&errno==EPIPE);signal(SIGPIPE,SIG_DFL);close(w);
 check("mknod makes a file",mknod("/tmp/plain",S_IFREG|0600,0)==0&&stat("/tmp/plain",&st)==0&&S_ISREG(st.st_mode)&&unlink("/tmp/plain")==0);
 check("mknod refuses a device",mknod("/tmp/device",S_IFCHR|0600,0)==-1&&errno==EPERM);
 check("a FIFO goes like a file",unlink(path)==0);
}
static void madvise_checks(void) {
 size_t size=3*4096;char *m=mmap(0,size,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);check("madvise setup",m!=MAP_FAILED);memset(m,'A',size);
 check("MADV_DONTNEED zeroes what it covers",madvise(m+4096,4096,MADV_DONTNEED)==0&&m[0]=='A'&&m[4096]==0&&m[8191]==0&&m[8192]=='A');
 m[4096]='B';check("and it can be written again",m[4096]=='B'&&madvise(m,size,MADV_DONTNEED)==0&&!m[0]&&!m[4096]&&!m[8192]);munmap(m,size);
 char *s=mmap(0,4096,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);s[0]='A';check("MADV_DONTNEED leaves shared memory",madvise(s,4096,MADV_DONTNEED)==0&&s[0]=='A');munmap(s,4096);
 int f=open("/tmp/madvise-file",O_CREAT|O_RDWR|O_TRUNC,0600);write(f,"file",4);char *c=mmap(0,4096,PROT_READ|PROT_WRITE,MAP_PRIVATE,f,0);close(f);unlink("/tmp/madvise-file");
 check("MADV_DONTNEED leaves a private copy of a file",c!=MAP_FAILED&&madvise(c,4096,MADV_DONTNEED)==0&&!memcmp(c,"file",4));munmap(c,4096);
 check("madvise refuses an unaligned address",madvise(m+1,4096,MADV_DONTNEED)==-1&&errno==EINVAL);
}
static void usage_checks(void) {
 pid_t child=fork();if(!child){pid_t inner=fork();if(!inner){for(volatile long i=0;i<100000000;i++);_exit(0);}wait(0);_exit(0);}
 struct rusage used={0},all={0};int status;
 int waited=wait4(child,&status,0,&used)==child&&getrusage(RUSAGE_CHILDREN,&all)==0;
 long us=used.ru_utime.tv_sec*1000000L+used.ru_utime.tv_usec;
 check("wait4 reports the CPU time of a child and its children",waited&&us>1000&&all.ru_utime.tv_sec*1000000L+all.ru_utime.tv_usec>=us);
}
int main(int argc,char **argv) {
 if(argc==3&&!strcmp(argv[1],"--check-affinity"))return affinity_at(atoi(argv[2]))?0:1;
 if(argc==2&&!strcmp(argv[1],"--affinity-only")){setbuf(stdout,0);affinity_checks();return failures?1:0;}
 if(argc==2&&!strcmp(argv[1],"--check-auxv"))return auxv_matches_stack()?0:1;
 if(argc==3&&!strcmp(argv[1],"--check-fd"))return fcntl(atoi(argv[2]),F_GETFD)==-1&&errno==EBADF?0:1;
 if(argc==3&&!strcmp(argv[1],"--ping")){setbuf(stdout,0);if(inet_pton(AF_INET,argv[2],&icmp_peer)!=1)return 2;icmp_checks();return failures?1:0;}
 int auxonly=argc==2&&!strcmp(argv[1],"--check-auxv-lifecycle");
 int local=argc==2&&!strcmp(argv[1],"--local");
 if(argc!=1&&!local&&!auxonly)return 2;
 setbuf(stdout,0); puts("unix: probe started");
 check("proc auxv matches initial stack",auxv_matches_stack());
 pid_t auxchild=fork();if(!auxchild)_exit(auxv_matches_stack()?0:1);
 int auxstatus=0;check("proc auxv survives fork",auxchild>0&&waitpid(auxchild,&auxstatus,0)==auxchild&&WIFEXITED(auxstatus)&&WEXITSTATUS(auxstatus)==0);
 check("proc auxv after exec",run("/bin/unix-probe --check-auxv")==0);
 if(auxonly)return failures?1:0;
 affinity_checks();
 pid_t spawned;char *spawn_args[]={"sh","-c","exit 9",0};int spawn_status=0;
 int spawn_error=posix_spawn(&spawned,"/bin/sh",0,0,spawn_args,environ);if(!spawn_error)waitpid(spawned,&spawn_status,0);
 check("posix_spawn and vfork",spawn_error==0&&WIFEXITED(spawn_status)&&WEXITSTATUS(spawn_status)==9);
 check("posix_spawn exec error",posix_spawn(&spawned,"/does-not-exist",0,0,spawn_args,environ)==ENOENT);
 int value=7;pid_t child=fork();if(!child){value=99;_exit(23);}int status=0;
 check("fork and wait",child>0&&waitpid(child,&status,0)==child&&WIFEXITED(status)&&WEXITSTATUS(status)==23&&value==7);
 check("busybox exec",run("/bin/busybox echo applet-exec")==0);
 check("pipe and redirection",run("printf 'hello\\n' | tr a-z A-Z > /tmp/result; test \"$(cat /tmp/result)\" = HELLO")==0);
 check("cwd and writable files",run("mkdir /tmp/work && cd /tmp/work && echo data > a && cp a b && mv b c && test \"$(pwd)\" = /tmp/work && rm a c && cd / && rmdir /tmp/work")==0);
 check("symlinks",run("ln -s /tmp/result /tmp/link && test \"$(cat /tmp/link)\" = HELLO && test \"$(readlink /tmp/link)\" = /tmp/result && rm /tmp/link")==0);
 check("script interpreter",run("printf '#!/bin/sh\\necho script-ok > /tmp/script-result\\n' > /tmp/script; chmod 755 /tmp/script; /tmp/script; test \"$(cat /tmp/script-result)\" = script-ok")==0);
 signal(SIGUSR1,handler); kill(getpid(),SIGUSR1); check("signal handler and return",got_signal==SIGUSR1);
 int master=posix_openpt(O_RDWR|O_NOCTTY);check("open ptmx",master>=0);
 if(master>=0){check("unlock pty",grantpt(master)==0&&unlockpt(master)==0);char *name=ptsname(master);int slave=name?open(name,O_RDWR|O_NOCTTY):-1;check("open slave",slave>=0);
  if(slave>=0){char data[32]={0};write(master,"ab\177c\n",5);int n=read(slave,data,sizeof(data));check("pty canonical erase",n==3&&!memcmp(data,"ac\n",3));
   struct termios attrs;int ok=tcgetattr(slave,&attrs)==0;cfmakeraw(&attrs);ok&=tcsetattr(slave,TCSANOW,&attrs)==0;write(master,"z",1);n=read(slave,data,1);check("pty raw mode",ok&&n==1&&data[0]=='z');
   struct winsize size={40,100,0,0},got={0};check("pty resize",ioctl(master,TIOCSWINSZ,&size)==0&&ioctl(slave,TIOCGWINSZ,&got)==0&&got.ws_row==40&&got.ws_col==100);close(slave);}
  close(master);}
 int fd=open("/tmp/fd-test",O_CREAT|O_RDWR|O_CLOEXEC,0600);char fdtext[24];snprintf(fdtext,sizeof(fdtext),"%d",fd);
 child=fork();if(!child){execl("/bin/unix-probe","unix-probe","--check-fd",fdtext,(char*)0);_exit(127);}waitpid(child,&status,0);check("fd close-on-exec",WIFEXITED(status)&&WEXITSTATUS(status)==0);
 check("dup2 preserves cloexec on same fd",dup2(fd,fd)==fd&&(fcntl(fd,F_GETFD)&FD_CLOEXEC));
 check("large fd rejected",dup2(fd,1000000)==-1&&errno==EBADF);
 check("zero-length null read and write",syscall(SYS_read,fd,0,0)==0&&syscall(SYS_write,fd,0,0)==0);
 check("oversized mmap rejected",syscall(MMAP,0,SIZE_MAX,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0)==-1);
 check("oversized munmap rejected",syscall(SYS_munmap,4096,SIZE_MAX)==-1);
 check("oversized mprotect rejected",syscall(SYS_mprotect,4096,SIZE_MAX,PROT_READ)==-1);
 check("unaligned mprotect rejected",syscall(SYS_mprotect,4097,4096,PROT_READ)==-1&&errno==EINVAL);
 check("fixed null mmap rejected",syscall(MMAP,0,4096,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS|MAP_FIXED,-1,0)==-1);
 void *after_bad=mmap(0,4096,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
 check("mmap works after rejected lengths",after_bad!=MAP_FAILED);if(after_bad!=MAP_FAILED)munmap(after_bad,4096);
 write(fd,"A",1);child=fork();if(!child){write(fd,"B",1);_exit(0);}waitpid(child,&status,0);write(fd,"C",1);lseek(fd,0,SEEK_SET);char shared_offset[4]={0};read(fd,shared_offset,3);check("fork shares open file descriptions",!strcmp(shared_offset,"ABC"));
 unlink("/tmp/fd-test");lseek(fd,0,SEEK_SET);check("unlinked fd remains readable",read(fd,shared_offset,3)==3);close(fd);
 void *shared=mmap(0,4096,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);*(volatile int*)shared=3;child=fork();if(!child){*(volatile int*)shared=11;_exit(0);}waitpid(child,&status,0);check("fork preserves shared mappings",*(volatile int*)shared==11);munmap(shared,4096);
 int reclaim=1;for(int i=0;i<20;i++){fd=open("/tmp/quota-test",O_CREAT|O_RDWR|O_TRUNC,0600);if(fd<0||ftruncate(fd,2*1024*1024)<0)reclaim=0;unlink("/tmp/quota-test");close(fd);}check("RAM quota reclaimed after unlink/close",reclaim);
 check("quoted empty arguments",run("test \"$(/bin/busybox printf '<%s>' '')\" = '<>'")==0);
 check("symlink directory creation",run("mkdir /tmp/actual && ln -s /tmp/actual /tmp/alias && echo through-link > /tmp/alias/new && test \"$(cat /tmp/actual/new)\" = through-link && rm /tmp/actual/new /tmp/alias && rmdir /tmp/actual")==0);
 fd=open("/tmp/root-secret",O_CREAT|O_WRONLY,0600);write(fd,"secret",6);close(fd);mkdir("/tmp/private-dir",0700);fd=open("/tmp/private-dir/public-file",O_CREAT|O_WRONLY,0644);close(fd);
 child=fork();if(!child){int ok=setgid(1000)==0&&setuid(1000)==0&&getuid()==1000&&geteuid()==1000;ok&=setuid(0)==-1&&errno==EPERM;ok&=open("/tmp/root-secret",O_RDONLY)==-1&&errno==EACCES;ok&=open("/tmp/private-dir/public-file",O_RDONLY)==-1&&errno==EACCES;_exit(ok?0:1);}waitpid(child,&status,0);check("credential drop and directory/file permissions",WIFEXITED(status)&&WEXITSTATUS(status)==0);

 check("process groups reject a nonexistent group",setpgid(0,2147483647)==-1&&errno==EPERM);
 child=fork();if(!child){signal(SIGCONT,SIG_IGN);got_signal=0;raise(SIGSTOP);_exit(got_signal==SIGUSR1?42:1);}
 int stopped=waitpid(child,&status,WUNTRACED)==child&&WIFSTOPPED(status);kill(child,SIGUSR1);usleep(10000);int stayed=waitpid(child,&status,WNOHANG)==0;kill(child,SIGCONT);waitpid(child,&status,0);
 check("stopped signals wait for ignored SIGCONT",stopped&&stayed&&WIFEXITED(status)&&WEXITSTATUS(status)==42);
 check("dynamically linked program and dlopen",run("/usr/bin/dyntest")==0);
#if !defined(__i386__)
 /* Not on 32-bit x86: Alpine builds that for a 686 with SSE2, which the root there does without. */
 check("Alpine's dynamically linked BusyBox",run("test \"$(/opt/alpine/bin/busybox sh -c 'x=$(/opt/alpine/bin/busybox echo 6); echo $((x*7))')\" = 42")==0);
#endif
#if defined(__riscv)
 check("dynamic linker as a command",run("/lib/ld-musl-riscv64.so.1 --list /usr/bin/dyntest | grep -q libc.so")==0);
#elif defined(__aarch64__)
 check("dynamic linker as a command",run("/lib/ld-musl-aarch64.so.1 --list /usr/bin/dyntest | grep -q libc.so")==0);
#elif defined(__i386__)
 check("dynamic linker as a command",run("/lib/ld-musl-i386.so.1 --list /usr/bin/dyntest | grep -q libc.so")==0);
#else
 check("dynamic linker as a command",run("/lib/ld-musl-x86_64.so.1 --list /usr/bin/dyntest | grep -q libc.so")==0);
#endif
 #if defined(__x86_64__)
 check("Go's runtime and net package",run("/bin/gocheck 10.0.2.15/24")==0);
#endif
 flock_checks();network_checks();icmp_checks();tun_checks();clock_checks();namespace_checks();directory_checks();fifo_checks();madvise_checks();usage_checks();
 check("missing executable",run("/does-not-exist")==127);
 // Without staged identities, which a network boot won't carry, they're made here from this boot's entropy.
 int staged=access("/etc/test-hostkey",F_OK)==0;
 check("host key provisioning",run(staged?"/usr/sbin/dropbearconvert openssh dropbear /etc/test-hostkey /etc/dropbear/hostkey":"mkdir -p /etc/dropbear && /usr/sbin/dropbearkey -t ed25519 -f /etc/dropbear/hostkey")==0);
 pid_t server=fork();if(!server){execl("/usr/sbin/dropbear","dropbear","-F","-r","/etc/dropbear/hostkey","-p","22",(char*)0);_exit(127);}
 check("sshd process",server>0);puts("unix: SSH READY");
 if(local){
  int ready=0;struct sockaddr_in addr={.sin_family=AF_INET,.sin_port=htons(22),.sin_addr={.s_addr=htonl(INADDR_LOOPBACK)}};
  for(int i=0;i<200;i++){int sock=socket(AF_INET,SOCK_STREAM,0);if(sock>=0){ready=connect(sock,(struct sockaddr*)&addr,sizeof(addr))==0;close(sock);}if(ready)break;usleep(10000);}
  check("local sshd listening",ready);
  int keys=run(staged?"/usr/sbin/dropbearconvert openssh dropbear /etc/test-client /etc/dropbear/client && /usr/sbin/dropbearconvert openssh dropbear /etc/test-stranger /etc/dropbear/stranger":"/usr/sbin/dropbearkey -t ed25519 -f /etc/dropbear/client && /usr/sbin/dropbearkey -t ed25519 -f /etc/dropbear/stranger && mkdir -p /root/.ssh && chmod 700 /root/.ssh && /usr/sbin/dropbearkey -y -f /etc/dropbear/client | grep ^ssh-ed25519 > /root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys")==0;
  check("local client key provisioning",keys);
  check("local SSH authenticated command",ready&&keys&&run_timed("/usr/sbin/dbclient -y -i /etc/dropbear/client -p 22 root@127.0.0.1 'printf unix-local-ssh-ok' > /tmp/local-ssh-output && test \"$(cat /tmp/local-ssh-output)\" = unix-local-ssh-ok")==0);
  check("local SSH rejects unauthorized key",ready&&keys&&run_timed("if /usr/sbin/dbclient -y -i /etc/dropbear/stranger -p 22 root@127.0.0.1 'exit 0' > /tmp/local-ssh-denied 2>&1; then exit 1; fi; grep -q 'No auth methods could be used' /tmp/local-ssh-denied")==0);
 }else{
  int seen=0;for(int i=0;i<6000;i++){if(access("/tmp/ssh-done",F_OK)==0){seen=1;break;}usleep(10000);}
  check("OpenSSH remote acceptance",seen);
 }
 if(server>0){kill(server,SIGTERM);while(waitpid(server,&status,0)<0&&errno==EINTR){}}
 printf("unix: %s (%d failures)\n",failures?"FAILED":"ALL PASSED",failures);return failures?1:0;
}
