#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define CHECK(x) do { if(!(x)){fprintf(stderr,"sigwait: line%d errno%d\n",__LINE__,errno);return 1;} }while(0)
/* The kernel's call that takes libc's timespec: on 32-bit Linux, the one with 64-bit seconds. */
#ifdef SYS_rt_sigtimedwait_time64
#define SIGTIMEDWAIT SYS_rt_sigtimedwait_time64
#else
#define SIGTIMEDWAIT SYS_rt_sigtimedwait
#endif
static volatile sig_atomic_t alarm_seen;
static void alarm_handler(int n){(void)n;alarm_seen++;}
static int sleep_ms(long ms){
 struct timespec left={ms/1000,(ms%1000)*1000000};
 while(nanosleep(&left,&left)!=0)if(errno!=EINTR)return -1;
 return 0;
}
static int wait_alarms(int count){
 for(int i=0;i<500&&alarm_seen<count;i++)if(sleep_ms(2)!=0)return 0;
 return alarm_seen>=count;
}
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
 errno=0;CHECK(syscall(SIGTIMEDWAIT,&set,NULL,&zero,16)==-1&&errno==EINVAL);
 errno=0;CHECK(sigtimedwait(&set,NULL,&bad)==-1&&errno==EINVAL);
 errno=0;CHECK(syscall(SIGTIMEDWAIT,&set,NULL,&negative,8)==-1&&errno==EINVAL);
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
 CHECK(syscall(SIGTIMEDWAIT,&set,NULL,&limit,8)==-1&&errno==EINTR&&alarm_seen);
 CHECK(waitpid(child,&status,0)==child&&status==0);
 /* The timer watcher must own its event queue, consume one-shot expiry once,
    and keep a cancelled or replaced deadline from delivering another signal. */
 alarm_seen=0;
 struct itimerval timer={{0,0},{0,20000}},off={{0,0},{0,0}};
 CHECK(setitimer(ITIMER_REAL,&timer,NULL)==0);CHECK(wait_alarms(1));
 CHECK(sleep_ms(80)==0&&alarm_seen==1);
 timer.it_interval.tv_usec=20000;
 CHECK(setitimer(ITIMER_REAL,&timer,NULL)==0);CHECK(wait_alarms(4));
 CHECK(setitimer(ITIMER_REAL,&off,NULL)==0);CHECK(sleep_ms(40)==0);
 int count=alarm_seen;CHECK(sleep_ms(80)==0&&alarm_seen==count);
 timer.it_interval.tv_usec=0;timer.it_value.tv_usec=80000;
 CHECK(setitimer(ITIMER_REAL,&timer,NULL)==0);
 timer.it_value.tv_usec=15000;CHECK(setitimer(ITIMER_REAL,&timer,NULL)==0);
 CHECK(wait_alarms(count+1));CHECK(sleep_ms(100)==0&&alarm_seen==count+1);
 CHECK(setitimer(ITIMER_REAL,&off,NULL)==0);
 puts("ok: signal wait ordering, consumption, timeout, interruption and realtime timers");return 0;
}
