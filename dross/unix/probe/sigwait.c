#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define CHECK(x) do { if(!(x)){fprintf(stderr,"sigwait: line%d errno%d\n",__LINE__,errno);return 1;} }while(0)
static volatile sig_atomic_t alarm_seen;
static void alarm_handler(int n){(void)n;alarm_seen=1;}
int main(void){
 sigset_t set,pending;sigemptyset(&set);sigaddset(&set,SIGUSR1);sigaddset(&set,SIGUSR2);
 CHECK(sigprocmask(SIG_BLOCK,&set,NULL)==0);
 struct timespec zero={0,0},delay={0,15000000},bad={0,1000000000},negative={-1,0};
 CHECK(raise(SIGUSR2)==0);CHECK(raise(SIGUSR1)==0);
 CHECK(sigpending(&pending)==0&&sigismember(&pending,SIGUSR2));
 siginfo_t info;
 CHECK(sigtimedwait(&set,&info,&zero)==SIGUSR1&&info.si_signo==SIGUSR1);
 CHECK(sigtimedwait(&set,NULL,&zero)==SIGUSR2);
 errno=0;CHECK(sigtimedwait(&set,NULL,&zero)==-1&&errno==EAGAIN);
 errno=0;CHECK(syscall(SYS_rt_sigtimedwait,&set,NULL,&zero,16)==-1&&errno==EINVAL);
 errno=0;CHECK(sigtimedwait(&set,NULL,&bad)==-1&&errno==EINVAL);
 errno=0;CHECK(syscall(SYS_rt_sigtimedwait,&set,NULL,&negative,8)==-1&&errno==EINVAL);
 struct timespec before,after;CHECK(clock_gettime(CLOCK_MONOTONIC,&before)==0);
 errno=0;CHECK(sigtimedwait(&set,NULL,&delay)==-1&&errno==EAGAIN);
 CHECK(clock_gettime(CLOCK_MONOTONIC,&after)==0);
 long long elapsed=(after.tv_sec-before.tv_sec)*1000000000LL+after.tv_nsec-before.tv_nsec;
 CHECK(elapsed>=12000000&&elapsed<5000000000LL);
 pid_t parent=getpid(),child=fork();CHECK(child>=0);
 if(!child){usleep(20000);_exit(kill(parent,SIGUSR2)!=0);}
 int sig=0,status=0;CHECK(sigwait(&set,&sig)==0&&sig==SIGUSR2);
 CHECK(waitpid(child,&status,0)==child&&status==0);
 CHECK(sigpending(&pending)==0&&!sigismember(&pending,SIGUSR2));
 CHECK(signal(SIGALRM,alarm_handler)!=SIG_ERR);child=fork();CHECK(child>=0);
 if(!child){usleep(20000);_exit(kill(parent,SIGALRM)!=0);}
 struct timespec limit={1,0};errno=0;
 /* musl's public sigtimedwait retries EINTR; check the kernel ABI directly. */
 CHECK(syscall(SYS_rt_sigtimedwait,&set,NULL,&limit,8)==-1&&errno==EINTR&&alarm_seen);
 CHECK(waitpid(child,&status,0)==child&&status==0);
 puts("ok: signal wait ordering, consumption, info, timeout, wakeup and interruption");return 0;
}
