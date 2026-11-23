/* Freestanding Linux client for the Unix authority VM fixture. */
#if defined(__riscv) || defined(__aarch64__)
enum { EXIT_GROUP=94, OPENAT=56, READ=63, SOCKET=198, GETSOCKNAME=204, REBOOT=142 };
#else
enum { EXIT_GROUP=231, OPENAT=257, READ=0, SOCKET=41, GETSOCKNAME=51, REBOOT=169 };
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

static int contains(const char *bytes, long length, const char *text) {
    for (long at = 0; at < length; ++at) {
        long i = 0;
        while (at + i < length && text[i] && bytes[at + i] == text[i]) ++i;
        if (!text[i]) return 1;
    }
    return 0;
}

void entry(U *stack) {
    CHECK(stack[0] == 2);
    char **argv = (char **)(stack + 1);
    if (argv[1][0] == 'p' || argv[1][0] == 'd') {
        long status = call(REBOOT, 0xfee1dead, 672274793, 0x01234567, 0, 0, 0);
        CHECK(argv[1][0] == 'd' && status == -1);
        quit(0);
    }
    CHECK(argv[1][0] == 'a' || argv[1][0] == 'b' || argv[1][0] == 'm' || argv[1][0] == 'r');
    int a = argv[1][0] != 'b';
    long fd = call(OPENAT, (U)-100, (U)"/proc/mounts", 0, 0, 0, 0);
    CHECK(fd >= 0);
    char mounts[1024];
    long length = call(READ, fd, (U)mounts, sizeof(mounts), 0, 0, 0);
    CHECK(length > 0);
    const char *mount = argv[1][0] == 'r' ? " / ext4 " : a ? " /authority-a " : " /authority-b ";
    CHECK(contains(mounts, length, mount));
    CHECK(!contains(mounts, length, a ? " /authority-b " : " /authority-a "));
    CHECK(!contains(mounts, length, " /denied "));
    long socket = call(SOCKET, 2, 2, 0, 0, 0, 0);
    CHECK(socket >= 0);
    unsigned char address[16] = {0};
    unsigned size = sizeof(address);
    CHECK(call(GETSOCKNAME, socket, (U)address, (U)&size, 0, 0, 0) == 0);
    CHECK(size == sizeof(address) && address[0] == 2 && address[4] == 127);
    CHECK(address[7] == (a ? 1 : 2));
#if defined(__x86_64__)
    if (argv[1][0] == 'm') {
        fd = call(OPENAT, (U)-100, (U)"/sys/firmware/acpi/tables/APIC", 0, 0, 0, 0);
        CHECK(fd >= 0);
        char signature[4];
        CHECK(call(READ, fd, (U)signature, sizeof(signature), 0, 0, 0) == 4);
        CHECK(contains(signature, sizeof(signature), "APIC"));
    }
#endif
    quit(0);
}
