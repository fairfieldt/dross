#if defined(__riscv) || defined(__aarch64__)
enum { EXIT_GROUP=94,GETPID=172,GETTID=178,UNAME=160,SOCKETPAIR=199,PIPE2=59,FCNTL=25,CLOSE=57,MMAP=222,MREMAP=216,MUNMAP=215,CLONE=220,FORK=220,FORK_FLAGS=17,EXECVE=221,WAIT4=260 };
#else
enum { EXIT_GROUP=231,GETPID=39,GETTID=186,UNAME=63,SOCKETPAIR=53,PIPE2=293,FCNTL=72,CLOSE=3,MMAP=9,MREMAP=25,MUNMAP=11,CLONE=56,FORK=57,FORK_FLAGS=0,EXECVE=59,WAIT4=61 };
#endif
typedef unsigned long U;
static long call(U n, U a, U b, U c, U d, U e, U f) {
#if defined(__riscv)
    register U a0 __asm__("a0")=a,a1 __asm__("a1")=b,a2 __asm__("a2")=c,a3 __asm__("a3")=d,a4 __asm__("a4")=e,a5 __asm__("a5")=f,a7 __asm__("a7")=n;
    __asm__ volatile("ecall" : "+r"(a0), "+r"(a1) : "r"(a2), "r"(a3), "r"(a4), "r"(a5), "r"(a7) : "memory");
    long ret=(long)a0;
#elif defined(__aarch64__)
    register U x0 __asm__("x0")=a,x1 __asm__("x1")=b,x2 __asm__("x2")=c,x3 __asm__("x3")=d,x4 __asm__("x4")=e,x5 __asm__("x5")=f,x8 __asm__("x8")=n;
    __asm__ volatile("svc #0" : "+r"(x0), "+r"(x1) : "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8) : "memory");
    long ret=(long)x0;
#else
    register U r10 __asm__("r10") = d, r8 __asm__("r8") = e, r9 __asm__("r9") = f;
    long ret; U value=c;
    __asm__ volatile("syscall" : "=a"(ret), "+d"(value) : "a"(n), "D"(a), "S"(b), "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
#endif
    return ret;
}
static void quit(int code) { call(EXIT_GROUP, code, 0, 0, 0, 0, 0); call(0x40000001, code, 0, 0, 0, 0, 0); for (;;) {} }
#define CHECK(x) do { if (!(x)) quit(__LINE__); } while (0)
static void after_interrupt(void) {
    U value;
#if defined(__riscv)
    U fcsr,tp; __asm__ volatile("fmv.x.d %0, f31; frcsr %1; mv %2, tp" : "=r"(value),"=r"(fcsr),"=r"(tp));
    CHECK(fcsr==0x60); CHECK(tp==0xfedcba9876543210UL);
#elif defined(__aarch64__)
    U fpcr,tp; __asm__ volatile("fmov %0, d31; mrs %1, fpcr; mrs %2, tpidr_el0" : "=r"(value),"=r"(fpcr),"=r"(tp));
    CHECK(fpcr==0x400000); CHECK(tp==0xfedcba9876543210UL);
#else
    __asm__ volatile("movq %%xmm15, %0" : "=r"(value));
#endif
    CHECK(value == 0x123456789abcdef0UL); call(0x40000001, 0, 0, 0, 0, 0, 0); for (;;) {}
}
void entry(U *stack) {
    char **argv = (char **)(stack + 1);
    if (stack[0] > 1 && (argv[1][0] == 'r' || argv[1][0] == 'b')) {
        long result = call(1002, argv[1][0] == 'b', 0, 0, 0, 0, 0);
        CHECK(argv[1][0] == 'b' && result == -5); quit(0);
    }
    if (stack[0] > 1 && argv[1][0] == 'j') {
        U value = 0x123456789abcdef0UL;
#if defined(__riscv)
        __asm__ volatile("fmv.d.x f31, %0; li t0, 0x60; fscsr t0; li tp, 0xfedcba9876543210" : : "r"(value) : "f31", "t0", "tp");
#elif defined(__aarch64__)
        __asm__ volatile("fmov d31, %0; msr fpcr, %1; msr tpidr_el0, %2" : : "r"(value), "r"(0x400000UL), "r"(0xfedcba9876543210UL) : "v31");
#else
        __asm__ volatile("movq %0, %%xmm15" : : "r"(value) : "xmm15");
#endif
        CHECK(call(1001, (U)after_interrupt, 0, 0, 0, 0, 0) == 0);
#if defined(__riscv)
        __asm__ volatile("1: j 1b" ::: "memory");
#elif defined(__aarch64__)
        __asm__ volatile("1: yield; b 1b" ::: "memory");
#else
        __asm__ volatile("1: pause; jmp 1b" ::: "memory");
#endif
        quit(100);
    }
    if (stack[0] > 1 && argv[1][0] == 'c') {
        U data = 0x12345678;
#if defined(__riscv)
        U fp = 0x123456789abcdef0UL;
        __asm__ volatile("fmv.d.x f31, %0; li t0, 0x60; fscsr t0; li tp, 0xfedcba9876543210" : : "r"(fp) : "f31", "t0", "tp");
#elif defined(__aarch64__)
        U fp = 0x123456789abcdef0UL;
        __asm__ volatile("fmov d31, %0; msr fpcr, %1; msr tpidr_el0, %2" : : "r"(fp), "r"(0x400000UL), "r"(0xfedcba9876543210UL) : "v31");
#endif
        CHECK(call(1000, (U)&data, 0, 0, 0, 0, 0) == 0);
        CHECK(data == 0xabcdef);
#if defined(__riscv)
        U value, fcsr, tp;
        __asm__ volatile("fmv.x.d %0, f31; frcsr %1; mv %2, tp" : "=r"(value), "=r"(fcsr), "=r"(tp));
        CHECK(value == fp); CHECK(fcsr == 0x60); CHECK(tp == 0xfedcba9876543210UL);
#elif defined(__aarch64__)
        U value, fpcr, tp;
        __asm__ volatile("fmov %0, d31; mrs %1, fpcr; mrs %2, tpidr_el0" : "=r"(value), "=r"(fpcr), "=r"(tp));
        CHECK(value == fp); CHECK(fpcr == 0x400000); CHECK(tp == 0xfedcba9876543210UL);
#endif
        quit(0);
    }
    long pid = call(GETPID, 0, 0, 0, 0, 0, 0);
    if (stack[0] > 1 && argv[1][0] == 'f') { CHECK(pid == -5); quit(0); }
    char expected = stack[0] > 1 && argv[1][0] == 'i' ? 'd' : 's';
    CHECK(pid > 0);
    CHECK(call(GETTID, 0, 0, 0, 0, 0, 0) == pid);
    // Native calls bypass the personality.
    CHECK(call(0x40000005, 0, 0, 0, 0, 0, 0) == 0);
    for (int i = 0; i < 20; ++i) {
        char uts[390];
        CHECK(call(UNAME, (U)uts, 0, 0, 0, 0, 0) == 0);
        CHECK(uts[65] == expected);
        CHECK(uts[65 + (expected == 's' ? 6 : 5)] == 0);
        CHECK(call(UNAME, 1, 0, 0, 0, 0, 0) == -14);
        CHECK(call(UNAME, (U)-100, 0, 0, 0, 0, 0) == -14);
    }
#if defined(__riscv)
    // The server-owned signal return code must stay executable and immutable across fork/exec.
    CHECK(call(226, 0x7ffff000UL, 4096, 3, 0, 0, 0) == -13);
#elif defined(__aarch64__)
    CHECK(call(226, 0x7ffffffff000UL, 4096, 3, 0, 0, 0) == -13);
#endif
    int pair[2];
    CHECK(call(SOCKETPAIR, 1, 1, 0, (U)pair, 0, 0) == 0);
    CHECK((call(FCNTL, pair[0], 3, 0, 0, 0, 0) & 3) == 2);
    CHECK((call(FCNTL, pair[1], 3, 0, 0, 0, 0) & 3) == 2);
    CHECK(call(FCNTL, pair[1], 4, 0x800, 0, 0, 0) == 0);
    CHECK((call(FCNTL, pair[1], 3, 0, 0, 0, 0) & 0x803) == 0x802);
    CHECK(call(CLOSE, pair[0], 0, 0, 0, 0, 0) == 0);
    CHECK(call(CLOSE, pair[1], 0, 0, 0, 0, 0) == 0);
    CHECK(call(PIPE2, (U)pair, 0, 0, 0, 0, 0) == 0);
    CHECK((call(FCNTL, pair[0], 3, 0, 0, 0, 0) & 3) == 0);
    CHECK((call(FCNTL, pair[1], 3, 0, 0, 0, 0) & 3) == 1);
    CHECK(call(CLOSE, pair[0], 0, 0, 0, 0, 0) == 0);
    CHECK(call(CLOSE, pair[1], 0, 0, 0, 0, 0) == 0);
    long map = call(MMAP, 0, 4096, 1, 0x22, (U)-1, 0);
    CHECK(map > 0); CHECK(call(UNAME, map, 0, 0, 0, 0, 0) == -14);
    CHECK(call(MUNMAP, map, 4096, 0, 0, 0, 0) == 0);
    map = call(MMAP, 0, 8192, 3, 0x22, (U)-1, 0);
    CHECK(map > 0);
    // musl's initial-stack size probe must stop at an unmapped page.
    CHECK(call(MREMAP, map, 4096, 8192, 0, 0, 0) == -12);
    CHECK(call(MREMAP, map, 12288, 16384, 0, 0, 0) == -14);
    CHECK(call(MUNMAP, map + 4096, 4096, 0, 0, 0, 0) == 0);
    CHECK(call(MREMAP, map + 4096, 4096, 8192, 0, 0, 0) == -14);
    CHECK(call(UNAME, map + 4096 - 64, 0, 0, 0, 0, 0) == -14);
    CHECK(call(MUNMAP, map, 4096, 0, 0, 0, 0) == 0);
    if (stack[0] > 1 && (argv[1][0] == 'e' || argv[1][4] == '-')) quit(0);
    // Failed clone startup must cancel preallocated observers without a child.
    for (int i = 0; i < 4; ++i)
        CHECK(call(CLONE, 0x110100, 0x100000, 0, 0, 0, 0) == -14);
    long child = call(FORK, FORK_FLAGS, 0, 0, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(call(GETPID, 0, 0, 0, 0, 0, 0) != pid);
        char uts[390]; CHECK(call(UNAME, (U)uts, 0, 0, 0, 0, 0) == 0); CHECK(uts[65] == expected);
        char *args[] = {"fixture", expected == 'd' ? "init-exec" : "exec", 0};
        char *env[] = {0};
        call(EXECVE, (U)"/fixture", (U)args, (U)env, 0, 0, 0); quit(99);
    }
    int status = -1;
    CHECK(call(WAIT4, child, (U)&status, 0, 0, 0, 0) == child); CHECK(status == 0);
    quit(0);
}
