/* Freestanding Linux client for the Unix authority VM fixture. */
#if defined(__riscv) || defined(__aarch64__)
enum { EXIT_GROUP=94, OPENAT=56, READ=63, SOCKET=198, GETSOCKNAME=204, REBOOT=142, FCNTL=25, MMAP=222, CLOSE=57 };
#else
enum { EXIT_GROUP=231, OPENAT=257, READ=0, SOCKET=41, GETSOCKNAME=51, REBOOT=169, FCNTL=72, MMAP=9, CLOSE=3 };
#endif
typedef unsigned long U;
static long invoke(U n, U a, U b, U c, U d, U e, U f, U *out) {
#if defined(__riscv)
    register U a0 __asm__("a0")=a,a1 __asm__("a1")=b,a2 __asm__("a2")=c,a3 __asm__("a3")=d,a4 __asm__("a4")=e,a5 __asm__("a5")=f,a7 __asm__("a7")=n;
    __asm__ volatile("ecall" : "+r"(a0), "+r"(a1) : "r"(a2), "r"(a3), "r"(a4), "r"(a5), "r"(a7) : "memory");
    long ret=(long)a0; U value=a1;
#elif defined(__aarch64__)
    register U x0 __asm__("x0")=a,x1 __asm__("x1")=b,x2 __asm__("x2")=c,x3 __asm__("x3")=d,x4 __asm__("x4")=e,x5 __asm__("x5")=f,x8 __asm__("x8")=n;
    __asm__ volatile("svc #0" : "+r"(x0), "+r"(x1) : "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8) : "memory");
    long ret=(long)x0; U value=x1;
#else
    register U r10 __asm__("r10") = d, r8 __asm__("r8") = e, r9 __asm__("r9") = f;
    long ret; U value=c;
    __asm__ volatile("syscall" : "=a"(ret), "+d"(value) : "a"(n), "D"(a), "S"(b), "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
#endif
    if (out) *out = value;
    return ret;
}
static long call(U n, U a, U b, U c, U d, U e, U f) {
    return invoke(n, a, b, c, d, e, f, 0);
}
static long native(U n, U a, U b, U *value) {
    return invoke(n | 0x40000000, a, b, 0, 0, 0, 0, value);
}
static void quit(int code) { call(EXIT_GROUP, code, 0, 0, 0, 0, 0); call(0x40000001, code, 0, 0, 0, 0, 0); for (;;) {} }
#define CHECK(x) do { if (!(x)) quit(__LINE__); } while (0)

enum {
    NATIVE_CLOSE=6, NATIVE_DUP=7, MEM_CREATE=8, CHANNEL_WRITE=14, CHANNEL_READ=15,
    NOTIFY_CREATE=17, NOTIFY_SIGNAL=18,
    MEM_SIZE=28, LEGACY_HANDLE_FD=32, SUPERVISOR_BORROW=168, IMPORT_FD=1,
    NATIVE_READ=1, NATIVE_MAP=8, NATIVE_WAIT=128,
};

static void check_legacy_kernel_import(void) {
    U memory, fd;
    CHECK(native(MEM_CREATE, 4096, 0, &memory) == 0);
    long status = native(SUPERVISOR_BORROW, IMPORT_FD, memory, &fd);
    CHECK(status == -1); // BadSyscall before the old kernel sent any request.
    CHECK(native(LEGACY_HANDLE_FD, memory, 0, &fd) == 0);
    CHECK(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0);
    CHECK(native(NATIVE_CLOSE, memory, 0, 0) == 0);
}

static void check_import(void) {
    U memory, read_only, no_map, fd, size;
    CHECK(native(MEM_CREATE, 4096, 0, &memory) == 0);
    // The borrowed grant has neither WRITE nor TRANSFER.
    CHECK(native(NATIVE_DUP, memory, NATIVE_READ | NATIVE_MAP, &read_only) == 0);
    CHECK(native(SUPERVISOR_BORROW, IMPORT_FD, read_only, &fd) == 0);
    CHECK((call(FCNTL, fd, 3, 0, 0, 0, 0) & 3) == 0);
    CHECK(call(MMAP, 0, 4096, 1, 1, fd, 0) > 0);
    CHECK(call(MMAP, 0, 4096, 3, 1, fd, 0) == -13);
    CHECK(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0);
    CHECK(native(MEM_SIZE, read_only, 0, &size) == 0 && size == 4096);

    CHECK(native(NATIVE_DUP, memory, NATIVE_READ, &no_map) == 0);
    CHECK(native(SUPERVISOR_BORROW, IMPORT_FD, no_map, &fd) == -4);
    CHECK(native(MEM_SIZE, no_map, 0, &size) == 0 && size == 4096);
    // An old client can still import the same owned capability.
    CHECK(native(LEGACY_HANDLE_FD, read_only, 0, &fd) == 0);
    CHECK(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0);
    CHECK(native(NATIVE_CLOSE, no_map, 0, 0) == 0);
    CHECK(native(NATIVE_CLOSE, read_only, 0, 0) == 0);
    CHECK(native(NATIVE_CLOSE, memory, 0, 0) == 0);

    U notify, wait, count = 0;
    CHECK(native(NOTIFY_CREATE, 0, 0, &notify) == 0);
    CHECK(native(NATIVE_DUP, notify, NATIVE_WAIT, &wait) == 0);
    CHECK(native(SUPERVISOR_BORROW, IMPORT_FD, wait, &fd) == 0);
    CHECK(native(NOTIFY_SIGNAL, notify, 1, 0) == 0);
    CHECK(call(READ, fd, (U)&count, sizeof(count), 0, 0, 0) == sizeof(count) && count == 1);
    CHECK(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0);
    CHECK(native(NATIVE_CLOSE, wait, 0, 0) == 0);
    CHECK(native(NATIVE_CLOSE, notify, 0, 0) == 0);
}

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
    if (argv[1][0] == 'f') {
        U fd;
        CHECK(native(SUPERVISOR_BORROW, IMPORT_FD, 1, &fd) == 0);
        CHECK((call(FCNTL, fd, 3, 0, 0, 0, 0) & 3) == 0);
        CHECK(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0);
        quit(0);
    }
    if (argv[1][0] == 'h') {
        char message;
        // Handle 1 is the bootstrap this launch installed.
        CHECK(call(0x40000000 | CHANNEL_WRITE, 1, (U)"r", 1, 0, 0, 0) == 0);
        CHECK(call(0x40000000 | CHANNEL_READ, 1, (U)&message, 1, 0, 0, (U)-1) == 0);
        CHECK(message == 'q');
        quit(0);
    }
    if (argv[1][0] == 'c') {
        check_legacy_kernel_import();
        quit(0);
    }
    if (argv[1][0] == 'i') {
        check_import();
        quit(0);
    }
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
