/* Native AArch64 Linux ABI checks, compiled against the target's musl headers. */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#ifndef __aarch64__
#error This fixture exercises the AArch64 instruction and signal ABI.
#endif
/* Linux v6.12 arch/arm64/include/uapi/asm/{sigcontext,ucontext}.h. */
_Static_assert(sizeof(ucontext_t)==4560,"ucontext4560");
_Static_assert(offsetof(ucontext_t,uc_mcontext)==176,"mcontext176");
_Static_assert(offsetof(mcontext_t,regs)==8,"regs8");
_Static_assert(offsetof(mcontext_t,sp)==256,"sp256");
_Static_assert(offsetof(mcontext_t,pc)==264,"pc264");
_Static_assert(offsetof(mcontext_t,pstate)==272,"pstate272");
_Static_assert(offsetof(mcontext_t,__reserved)==288,"reserved288");
struct fpsimd { uint32_t magic, size, fpsr, fpcr; __uint128_t v[32]; };
_Static_assert(sizeof(struct fpsimd)==528 && FPSIMD_MAGIC==0x46508001,"fpsimd528");
static int failures;
#define CHECK(name, condition) do { if(condition) printf("a64-signal: ok %s\n",name); else {printf("a64-signal: FAIL %s line %d errno %d\n",name,__LINE__,errno); failures++;} } while(0)
static _Thread_local uint64_t local = 0x123456789abcdef0ULL;
static unsigned char alternate[32768] __attribute__((aligned(16)));
static volatile sig_atomic_t count, handler_bad, inspect_fp;
static uint64_t expected_tp;
static const uint64_t fp_pattern = 0x400921fb54442d18ULL;
/* Round toward plus infinity, which nothing else here sets. */
static const uint64_t fpcr_pattern = 0x400000;
static uint64_t thread_pointer(void) { uint64_t tp; __asm__ volatile("mrs %0,tpidr_el0":"=r"(tp)); return tp; }
static void handler(int sig, siginfo_t *info, void *context) {
    ucontext_t *uc = context;
    unsigned char marker;
    uintptr_t at = (uintptr_t)&marker;
    if (sig!=SIGUSR1 || info->si_signo!=SIGUSR1 || local!=0x123456789abcdef0ULL ||
        at<(uintptr_t)alternate || at>=(uintptr_t)alternate+sizeof alternate ||
        thread_pointer()!=expected_tp ||
        uc->uc_mcontext.pc<4096 || uc->uc_mcontext.pc>=(1ULL<<47) ||
        !uc->uc_mcontext.sp || (uc->uc_mcontext.pstate&0xf)!=0) handler_bad=1;
    if(inspect_fp) {
        struct fpsimd *fp=(struct fpsimd*)uc->uc_mcontext.__reserved;
        struct { uint32_t magic, size; } *end=(void*)(fp+1);
        if(fp->magic!=FPSIMD_MAGIC || fp->size!=sizeof *fp || (uint64_t)fp->v[0]!=fp_pattern || fp->fpcr!=fpcr_pattern ||
            end->magic!=0 || end->size!=0) handler_bad=2;
        /* The interrupted x0 is the syscall's result slot; its callee-saved neighbours are the caller's. */
        if(uc->uc_mcontext.regs[20]!=0x2020202020202020ULL) handler_bad=3;
    }
    /* Sigreturn must restore the sealed image rather than this handler's FP. */
    __asm__ volatile("fmov d0,xzr\nmsr fpcr,xzr" ::: "v0", "memory");
    count++;
}
/* Returns with `ret`, to whatever x30 the signal entry set. */
extern void bare(int);
__asm__(".pushsection .text\n.global bare\n.type bare,%function\nbare:\n adrp x0,bare_flag\n mov w1,#1\n str w1,[x0,:lo12:bare_flag]\n ret\n.popsection\n");
int bare_flag;
static void nested(int sig) { (void)sig; raise(SIGUSR1); raise(SIGUSR1); }
static sigjmp_buf recovered;
static volatile uintptr_t fault_address; static volatile int fault_code;
static void fault(int sig, siginfo_t *info, void *context) { (void)context; fault_address=(uintptr_t)info->si_addr; fault_code=sig; siglongjmp(recovered,1); }
/* The architecture's sequence for one cache line. Zig 0.14.1's __clear_cache leaves out the barrier after `ic ivau`,
   and on an M3 under HVF that runs stale code. */
static void sync_code(volatile uint32_t *at) { __asm__ volatile("dc cvau,%0\ndsb ish\nic ivau,%0\ndsb ish\nisb"::"r"(at):"memory"); }
static pthread_t main_thread;
static int pipefd[2];
static void *writer(void *unused) {
    (void)unused;
    if(local!=0x123456789abcdef0ULL) return (void*)1;
    local=0xfedcba9876543210ULL;
    usleep(30000);
    if(pthread_kill(main_thread,SIGUSR1)) return (void*)2;
    usleep(30000);
    if(write(pipefd[1],"r",1)!=1) return (void*)3;
    return local==0xfedcba9876543210ULL ? NULL : (void*)4;
}
int main(void) {
    setbuf(stdout,0);
    alarm(30);
    expected_tp=thread_pointer();
    stack_t alt={.ss_sp=alternate,.ss_size=sizeof alternate};
    CHECK("alternate stack setup",sigaltstack(&alt,NULL)==0);
    struct sigaction sa={.sa_sigaction=handler,.sa_flags=SA_SIGINFO|SA_ONSTACK|SA_RESTART};
    sigemptyset(&sa.sa_mask);
    CHECK("kernel sigaction with a restorer",sigaction(SIGUSR1,&sa,NULL)==0);
    struct sigaction old;
    CHECK("sigaction round trip",sigaction(SIGUSR1,NULL,&old)==0 && old.sa_sigaction==handler && (old.sa_flags&sa.sa_flags)==sa.sa_flags);
    register long x0 __asm__("x0")=getpid(), x1 __asm__("x1")=syscall(SYS_gettid), x2 __asm__("x2")=SIGUSR1;
    register long x8 __asm__("x8")=SYS_tgkill;
    register uint64_t x20 __asm__("x20")=0x2020202020202020ULL;
    uint64_t restored_fp, restored_fpcr;
    inspect_fp=1;
    __asm__ volatile("fmov d0,%[value]\nmsr fpcr,%[control]\nsvc #0\nfmov %[fp],d0\nmrs %[fpcr],fpcr\nmsr fpcr,xzr"
        : "+r"(x0), [fp]"=r"(restored_fp), [fpcr]"=r"(restored_fpcr)
        : "r"(x1), "r"(x2), "r"(x8), "r"(x20), [value]"r"(fp_pattern), [control]"r"(fpcr_pattern) : "v0","memory");
    inspect_fp=0;
    CHECK("siginfo, registers, TLS and FP record in the ucontext",x0==0 && count==1 && handler_bad==0);
    CHECK("sealed FP and FPCR restore",restored_fp==fp_pattern && restored_fpcr==fpcr_pattern);
    CHECK("pipe setup",pipe(pipefd)==0);
    pthread_t thread; main_thread=pthread_self();
    int created=pthread_create(&thread,NULL,writer,NULL);
    CHECK("pthread clone TLS",created==0);
    if(!created) {
        char value=0; void *result=(void*)5;
        CHECK("SA_RESTART restores the original syscall's arguments",read(pipefd[0],&value,1)==1 && value=='r');
        CHECK("pthread join clear-tid and private TLS",pthread_join(thread,&result)==0 && result==NULL && local==0x123456789abcdef0ULL && count==2 && !handler_bad);
    }
    close(pipefd[0]); close(pipefd[1]);
    struct sigaction nest={.sa_handler=nested}; sigemptyset(&nest.sa_mask);
    CHECK("nested handler setup",sigaction(SIGUSR2,&nest,NULL)==0);
    raise(SIGUSR2);
    CHECK("nested signal snapshots and alternate-stack return",count==4 && !handler_bad);
    pid_t child=fork();
    if(child==0) _exit(local==0x123456789abcdef0ULL && count==4 && thread_pointer()==expected_tp ? 0 : 1);
    int status=0;
    CHECK("fork inherits TLS and signal state",child>0 && waitpid(child,&status,0)==child && status==0);
    /* A handler with no restorer needs Linux's vDSO role: the fixed page returns through sigreturn. */
    {
        struct { void (*handler)(int); unsigned long flags; void (*restorer)(void); unsigned mask[2]; } raw={0};
        raw.handler=bare;
        CHECK("sigaction without SA_RESTORER",syscall(SYS_rt_sigaction,SIGWINCH,&raw,NULL,8)==0);
        raise(SIGWINCH);
        CHECK("handler returns through the shared sigreturn page",bare_flag==1);
    }
    uint32_t *trampoline=(uint32_t*)((1ULL<<47)-4096);
    errno=0;
    CHECK("shared restorer cannot become writable",mprotect(trampoline,4096,PROT_READ|PROT_WRITE|PROT_EXEC)==-1 && errno==EACCES);
    /* Code written at run time, with the cache maintenance user mode does for itself. */
    uint32_t *code=mmap(NULL,4096,PROT_READ|PROT_WRITE|PROT_EXEC,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK("executable mapping",code!=MAP_FAILED);
    if(code!=MAP_FAILED) {
        code[0]=0x528000e0; code[1]=0xd65f03c0; /* mov w0,#7; ret */
        sync_code(code);
        CHECK("generated code runs",((int(*)(void))code)()==7);
        int updates=0;
        for(int value=8;value<72;value++) {
            code[0]=0x52800000|(uint32_t)value<<5; /* mov w0,#value */
            sync_code(code);
            updates+=((int(*)(void))code)()==value;
        }
        CHECK("every update to running code takes effect",updates==64);
        CHECK("execute permission can go",mprotect(code,4096,PROT_READ)==0);
        struct sigaction segv={.sa_sigaction=fault,.sa_flags=SA_SIGINFO|SA_NODEFER}; sigemptyset(&segv.sa_mask);
        sigaction(SIGSEGV,&segv,NULL);
        if(!sigsetjmp(recovered,1)) ((int(*)(void))code)();
        CHECK("running a non-executable page is SIGSEGV",fault_code==SIGSEGV);
        fault_code=0;
        if(!sigsetjmp(recovered,1)) code[0]=0;
        CHECK("writing a read-only page is SIGSEGV",fault_code==SIGSEGV);
        munmap(code,4096);
    }
    alarm(0);
    printf("a64-signal: %s\n",failures ? "FAILED" : "all checks passed");
    return failures ? 1 : 0;
}
