typedef unsigned long U;
static long call(U n, U a, U b, U c, U d, U e, U f) {
    register U r10 __asm__("r10") = d, r8 __asm__("r8") = e, r9 __asm__("r9") = f;
    long ret;
    __asm__ volatile("syscall" : "=a"(ret) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return ret;
}
static void quit(int code) { call(231, code, 0, 0, 0, 0, 0); call(0x40000001, code, 0, 0, 0, 0, 0); for (;;) {} }
#define CHECK(x) do { if (!(x)) quit(__LINE__); } while (0)
static void after_interrupt(void) {
    U value; __asm__ volatile("movq %%xmm15, %0" : "=r"(value));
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
        __asm__ volatile("movq %0, %%xmm15" : : "r"(value) : "xmm15");
        CHECK(call(1001, (U)after_interrupt, 0, 0, 0, 0, 0) == 0);
        __asm__ volatile("1: pause; jmp 1b" ::: "memory");
        quit(100);
    }
    if (stack[0] > 1 && argv[1][0] == 'c') {
        U data = 0x12345678; CHECK(call(1000, (U)&data, 0, 0, 0, 0, 0) == 0); CHECK(data == 0xabcdef); quit(0);
    }
    long pid = call(39, 0, 0, 0, 0, 0, 0);
    if (stack[0] > 1 && argv[1][0] == 'f') { CHECK(pid == -5); quit(0); }
    char expected = stack[0] > 1 && argv[1][0] == 'i' ? 'd' : 's';
    CHECK(pid > 0);
    CHECK(call(186, 0, 0, 0, 0, 0, 0) == pid);
    // Native calls bypass the personality.
    CHECK(call(0x40000005, 0, 0, 0, 0, 0, 0) == 0);
    for (int i = 0; i < 20; ++i) {
        char uts[390];
        CHECK(call(63, (U)uts, 0, 0, 0, 0, 0) == 0);
        CHECK(uts[65] == expected);
        CHECK(uts[65 + (expected == 's' ? 6 : 5)] == 0);
        CHECK(call(63, 1, 0, 0, 0, 0, 0) == -14);
        CHECK(call(63, (U)-100, 0, 0, 0, 0, 0) == -14);
    }
    long map = call(9, 0, 4096, 1, 0x22, (U)-1, 0);
    CHECK(map > 0); CHECK(call(63, map, 0, 0, 0, 0, 0) == -14);
    CHECK(call(11, map, 4096, 0, 0, 0, 0) == 0);
    map = call(9, 0, 8192, 3, 0x22, (U)-1, 0);
    CHECK(map > 0); CHECK(call(11, map + 4096, 4096, 0, 0, 0, 0) == 0);
    CHECK(call(63, map + 4096 - 64, 0, 0, 0, 0, 0) == -14);
    CHECK(call(11, map, 4096, 0, 0, 0, 0) == 0);
    if (stack[0] > 1 && (argv[1][0] == 'e' || argv[1][4] == '-')) quit(0);
    // Failed clone startup must cancel preallocated observers without a child.
    for (int i = 0; i < 4; ++i)
        CHECK(call(56, 0x110100, 0x100000, 0, 0, 0, 0) == -14);
    long child = call(57, 0, 0, 0, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(call(39, 0, 0, 0, 0, 0, 0) != pid);
        char uts[390]; CHECK(call(63, (U)uts, 0, 0, 0, 0, 0) == 0); CHECK(uts[65] == expected);
        char *args[] = {"fixture", expected == 'd' ? "init-exec" : "exec", 0};
        char *env[] = {0};
        call(59, (U)"/fixture", (U)args, (U)env, 0, 0, 0); quit(99);
    }
    int status = -1;
    CHECK(call(61, child, (U)&status, 0, 0, 0, 0) == child); CHECK(status == 0);
    quit(0);
}
