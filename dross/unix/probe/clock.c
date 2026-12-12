/* The clocks a program reads without a vDSO, which the kernel answers for the time-only ones: each kind never goes
   back, on one thread or across threads; REALTIME is MONOTONIC plus one fixed offset and agrees with gettimeofday and
   time(), which unixd answers; and setting the time either is refused or keeps REALTIME where it was. Included by
   main.c. */

/* The kernel's own calls. 32-bit Linux has two of each: musl names the first for its 32-bit time and reads the
   clocks with the second. gettimeofday's timeval is two longs wherever it is called; libc's is not. */
#ifdef SYS_clock_gettime64
#define CLOCK_GETTIME SYS_clock_gettime64
#define GETTIMEOFDAY SYS_gettimeofday_time32
#define SETTIMEOFDAY SYS_settimeofday_time32
#else
#define CLOCK_GETTIME SYS_clock_gettime
#define GETTIMEOFDAY SYS_gettimeofday
#define SETTIMEOFDAY SYS_settimeofday
#endif
static long long ns_of(clockid_t clock){struct timespec t;if(clock_gettime(clock,&t))return -1;return (long long)t.tv_sec*1000000000LL+t.tv_nsec;}
static _Atomic long long clock_latest;
static _Atomic int clock_backwards;
static void *clock_reader(void *arg){
 (void)arg;
 for(int i=0;i<50000;i++){
  long long seen=atomic_load(&clock_latest),now=ns_of(CLOCK_MONOTONIC);
  if(now<seen)atomic_fetch_add(&clock_backwards,1);
  while(seen<now&&!atomic_compare_exchange_weak(&clock_latest,&seen,now)){}
 }
 return 0;
}
static void clock_checks(void){
 const clockid_t kinds[]={CLOCK_MONOTONIC,CLOCK_MONOTONIC_RAW,CLOCK_MONOTONIC_COARSE,CLOCK_BOOTTIME,CLOCK_REALTIME,CLOCK_REALTIME_COARSE};
 int steady=1;
 for(unsigned k=0;k<sizeof kinds/sizeof *kinds;k++){long long last=ns_of(kinds[k]);if(last<0)steady=0;
  for(int i=0;i<20000&&steady;i++){long long now=ns_of(kinds[k]);if(now<last)steady=0;last=now;}}
 check("each clock never goes back on one thread",steady);
 /* Four threads, each reading after it has seen what the others read: none sees a time before one already seen. */
 pthread_t t[4];atomic_store(&clock_latest,0);atomic_store(&clock_backwards,0);
 for(int i=0;i<4;i++)pthread_create(&t[i],0,clock_reader,0);
 for(int i=0;i<4;i++)pthread_join(t[i],0);
 check("MONOTONIC never goes back across threads",atomic_load(&clock_backwards)==0);
 long long mono=ns_of(CLOCK_MONOTONIC),boot=ns_of(CLOCK_BOOTTIME),raw=ns_of(CLOCK_MONOTONIC_RAW);
 check("BOOTTIME and MONOTONIC_RAW keep with MONOTONIC",boot-mono>=0&&boot-mono<50000000LL&&raw-mono>=0&&raw-mono<50000000LL);
 long long before=ns_of(CLOCK_REALTIME)-ns_of(CLOCK_MONOTONIC);
 struct timespec nap={0,20000000};nanosleep(&nap,0);
 long long after=ns_of(CLOCK_REALTIME)-ns_of(CLOCK_MONOTONIC);
 check("REALTIME is MONOTONIC plus a fixed offset",llabs(after-before)<5000000LL);
 long tv[2];long long real=ns_of(CLOCK_REALTIME);int got=syscall(GETTIMEOFDAY,tv,0);
 long long gtod=(long long)tv[0]*1000000000LL+tv[1]*1000LL;
 check("REALTIME agrees with gettimeofday",got==0&&llabs(gtod-real)<50000000LL);
 time_t secs=time(0);check("REALTIME agrees with time()",llabs((long long)secs-ns_of(CLOCK_REALTIME)/1000000000LL)<=1);
 check("REALTIME is after 2020",ns_of(CLOCK_REALTIME)/1000000000LL>1577836800LL);
 /* Setting it to what it is: refused here (the clock comes from the hardware), and either way it stays. */
 struct timespec now;clock_gettime(CLOCK_REALTIME,&now);
 errno=0;int set=clock_settime(CLOCK_REALTIME,&now);int why=errno;
 long long later=ns_of(CLOCK_REALTIME)-ns_of(CLOCK_MONOTONIC);
 check("setting REALTIME is refused or keeps it",(set==-1&&why==EPERM)||set==0);
 check("REALTIME stays where it was after a set",llabs(later-after)<50000000LL);
 errno=0;set=syscall(SETTIMEOFDAY,tv,0);why=errno;
 check("settimeofday is refused or keeps REALTIME",(set==-1&&(why==EPERM||why==ENOSYS))||set==0);
 check("REALTIME stays where it was after settimeofday",llabs(ns_of(CLOCK_REALTIME)-ns_of(CLOCK_MONOTONIC)-after)<50000000LL);
 struct timespec bad;check("clock_gettime of a CPU clock still works",clock_gettime(CLOCK_PROCESS_CPUTIME_ID,&bad)==0);
 check("clock_gettime to a bad address is EFAULT",syscall(CLOCK_GETTIME,CLOCK_MONOTONIC,(void*)8)==-1&&errno==EFAULT);
}
