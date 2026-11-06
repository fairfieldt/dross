/* Native RV64 Linux ABI checks, compiled against the target's musl headers. */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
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
#if !defined(__riscv) || __riscv_xlen != 64
#error This fixture exercises the RV64 instruction and signal ABI.
#endif
/* Linux v6.12 arch/riscv/include/uapi/asm/{ptrace,sigcontext,ucontext}.h. */
_Static_assert(sizeof(ucontext_t)==960,"ucontext960");
_Static_assert(offsetof(ucontext_t,uc_mcontext)==176,"mcontext176");
_Static_assert(sizeof(((ucontext_t*)0)->uc_mcontext.__gregs)==256,"gregs256");
_Static_assert(sizeof(((ucontext_t*)0)->uc_mcontext.__fpregs)==528,"fp528");
_Static_assert(offsetof(mcontext_t,__fpregs)==256,"FP after pc+x1..x31");
static int failures;
#define CHECK(name, condition) do { if(condition) printf("rv-signal: ok %s\n",name); else {printf("rv-signal: FAIL %s line=%d errno=%d\n",name,__LINE__,errno); failures++;} } while(0)
static _Thread_local uint64_t local = 0x123456789abcdef0ULL;
static unsigned char alternate[32768] __attribute__((aligned(16)));
static volatile sig_atomic_t count, handler_bad, inspect_fp;
static uint64_t expected_tp, seen_tp, seen_fp, seen_fcsr;
static const uint64_t fp_pattern = 0x400921fb54442d18ULL;
static void handler(int sig, siginfo_t *info, void *context) {
    ucontext_t *uc = context;
    unsigned char marker;
    uintptr_t at = (uintptr_t)&marker;
    if (sig!=SIGUSR1 || info->si_signo!=SIGUSR1 || local!=0x123456789abcdef0ULL ||
        at<(uintptr_t)alternate || at>=(uintptr_t)alternate+sizeof alternate ||
        uc->uc_mcontext.__gregs[REG_TP]!=expected_tp ||
        uc->uc_mcontext.__gregs[REG_PC]<4096 || uc->uc_mcontext.__gregs[REG_PC]>=0x80000000ULL ||
        !uc->uc_mcontext.__gregs[REG_SP]) handler_bad=1;
    if(inspect_fp) { seen_tp=uc->uc_mcontext.__gregs[REG_TP]; seen_fp=uc->uc_mcontext.__fpregs.__d.__f[0]; seen_fcsr=uc->uc_mcontext.__fpregs.__d.__fcsr; }
    if (inspect_fp && (uc->uc_mcontext.__fpregs.__d.__f[0]!=fp_pattern ||
        uc->uc_mcontext.__fpregs.__d.__fcsr!=0x60)) handler_bad=2;
    /* Sigreturn must restore the sealed image rather than this handler's FP. */
    __asm__ volatile("fmv.d.x ft0,zero\ncsrw fcsr,zero" ::: "ft0", "memory");
    count++;
}
static void nested(int sig) { (void)sig; raise(SIGUSR1); raise(SIGUSR1); }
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
    alarm(30);
    __asm__ volatile("mv %0,tp" : "=r"(expected_tp));
    stack_t alt={.ss_sp=alternate,.ss_size=sizeof alternate};
    CHECK("alternate stack setup",sigaltstack(&alt,NULL)==0);
    struct sigaction sa={.sa_sigaction=handler,.sa_flags=SA_SIGINFO|SA_ONSTACK|SA_RESTART};
    sigemptyset(&sa.sa_mask);
    CHECK("RV24-byte kernel sigaction",sigaction(SIGUSR1,&sa,NULL)==0);
    struct sigaction old;
    CHECK("sigaction round trip",sigaction(SIGUSR1,NULL,&old)==0 && old.sa_sigaction==handler && (old.sa_flags&sa.sa_flags)==sa.sa_flags);
    register long a0 __asm__("a0")=getpid(), a1 __asm__("a1")=syscall(SYS_gettid), a2 __asm__("a2")=SIGUSR1;
    register long a7 __asm__("a7")=SYS_tgkill;
    uint64_t restored_fp, restored_fcsr;
    inspect_fp=1;
    __asm__ volatile("fmv.d.x ft0,%[value]\nli t0,0x60\ncsrw fcsr,t0\necall\nfmv.x.d %[fp],ft0\ncsrr %[fcsr],fcsr\ncsrw fcsr,zero"
        : "+r"(a0), [fp]"=r"(restored_fp), [fcsr]"=r"(restored_fcsr)
        : "r"(a1), "r"(a2), "r"(a7), [value]"r"(fp_pattern) : "t0","ft0","memory");
    inspect_fp=0;
    if(handler_bad || restored_fp!=fp_pattern || restored_fcsr!=0x60) printf("rv-signal: fp diagnostic bad=%d count=%d tp=%llx/%llx saved=%llx/%llx restored=%llx/%llx syscall=%ld\n",handler_bad,count,(unsigned long long)seen_tp,(unsigned long long)expected_tp,(unsigned long long)seen_fp,(unsigned long long)seen_fcsr,(unsigned long long)restored_fp,(unsigned long long)restored_fcsr,a0);
    CHECK("siginfo ucontext TP PC SP and FP/FCSR",a0==0 && count==1 && handler_bad==0);
    CHECK("sealed FP and FCSR restore",restored_fp==fp_pattern && restored_fcsr==0x60);
    CHECK("pipe setup",pipe(pipefd)==0);
    pthread_t thread; main_thread=pthread_self();
    int created=pthread_create(&thread,NULL,writer,NULL);
    CHECK("pthread clone TLS",created==0);
    if(!created) {
        char value=0; void *result=(void*)5;
        CHECK("SA_RESTART restores original RV syscall args",read(pipefd[0],&value,1)==1 && value=='r');
        CHECK("pthread join clear-tid and private TLS",pthread_join(thread,&result)==0 && result==NULL && local==0x123456789abcdef0ULL && count==2 && !handler_bad);
    }
    close(pipefd[0]); close(pipefd[1]);
    struct sigaction nest={.sa_handler=nested}; sigemptyset(&nest.sa_mask);
    CHECK("nested handler setup",sigaction(SIGUSR2,&nest,NULL)==0);
    raise(SIGUSR2);
    CHECK("nested signal snapshots and alternate-stack return",count==4 && !handler_bad);
    pid_t child=fork();
    if(child==0) _exit(local==0x123456789abcdef0ULL && count==4 ? 0 : 1);
    int status=0;
    CHECK("fork inherits live TP and signal state",child>0 && waitpid(child,&status,0)==child && status==0);
    uint32_t *trampoline=(uint32_t*)0x7ffff000;
    uint32_t saved_code[2]={trampoline[0],trampoline[1]};
    errno=0;
    CHECK("shared restorer cannot become writable",mprotect(trampoline,4096,PROT_READ|PROT_WRITE|PROT_EXEC)==-1 && errno==EACCES);
    child=fork();
    if(child==0) {
        errno=0;
        _exit(mprotect(trampoline,4096,PROT_READ|PROT_WRITE|PROT_EXEC)==-1 && errno==EACCES ? 0 : 1);
    }
    status=0;
    CHECK("fork preserves immutable shared restorer",child>0 && waitpid(child,&status,0)==child && status==0 && trampoline[0]==saved_code[0] && trampoline[1]==saved_code[1]);
    uint32_t *code=mmap(NULL,4096,PROT_READ|PROT_WRITE|PROT_EXEC,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK("executable mapping",code!=MAP_FAILED);
    if(code!=MAP_FAILED) {
        code[0]=0x00700513; code[1]=0x00008067;
        CHECK("flush icache accepts unmapped and wrapping hints",syscall(259,~0UL,0,0)==0 && ((int(*)(void))code)()==7);
        code[0]=0x00900513;
        CHECK("flush icache local flag and updated code",syscall(259,0,~0UL,1)==0 && ((int(*)(void))code)()==9);
        errno=0; CHECK("flush icache rejects unknown flags",syscall(259,0,0,2)==-1 && errno==EINVAL);
        munmap(code,4096);
    }
    alarm(0);
    printf("rv-signal: %s\n",failures ? "FAILED" : "all checks passed");
    return failures ? 1 : 0;
}
