/* The i386 Linux ABI under unixd: the calls only a 32-bit program makes, or makes in its own form, each held to what
 * Linux does; signals on both kinds of frame; threads and their TLS. Built static for a Pentium by
 * i586/test-linux.py. Each check prints a line, a FAIL with errno and line where one fails; the last line says
 * PASSED or FAILED, and so does the exit status. The structures the kernel takes are written out here as Linux's
 * i386 headers give them, since musl's own are its 64-bit-time forms. */
#define _GNU_SOURCE
#include <asm/ldt.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <poll.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

_Static_assert(sizeof(long) == 4 && sizeof(void *) == 4, "ILP32");

static int failures;
#define CHECK(what, ok) do { if (ok) printf("i386-test: ok %s\n", what); \
    else { printf("i386-test: FAIL %s errno=%d line=%d\n", what, errno, __LINE__); failures++; } } while (0)
#define SECTION(name) printf("i386-test: %s\n", name)

/* Linux's i386 structures. */
struct kstat64 {
    unsigned long long dev; unsigned char pad0[4]; unsigned long ino32; unsigned mode, nlink; unsigned long uid, gid;
    unsigned long long rdev; unsigned char pad3[4]; long long size; unsigned long blksize; unsigned long long blocks;
    unsigned long atime, atime_nsec, mtime, mtime_nsec, ctime, ctime_nsec; unsigned long long ino;
};
_Static_assert(sizeof(struct kstat64) == 96 && offsetof(struct kstat64, size) == 44 && offsetof(struct kstat64, ino) == 88, "stat64");
struct kstat {
    unsigned long dev, ino; unsigned short mode, nlink, uid, gid; unsigned long rdev, size, blksize, blocks;
    unsigned long atime, atime_nsec, mtime, mtime_nsec, ctime, ctime_nsec, unused[2];
};
_Static_assert(sizeof(struct kstat) == 64, "stat");
struct kstatfs64 {
    unsigned type, bsize; unsigned long long blocks, bfree, bavail, files, ffree; int fsid[2]; unsigned namelen, frsize,
    flags, spare[4];
};
_Static_assert(sizeof(struct kstatfs64) == 84, "statfs64");
struct kflock { short type, whence; long start, len; int pid; };
struct kflock64 { short type, whence; long long start, len; int pid; };
_Static_assert(sizeof(struct kflock) == 16 && sizeof(struct kflock64) == 24, "flock");
struct old_time { long sec, frac; };
struct time64 { long long sec; long nsec, pad; };
struct old_sigaction { void (*handler)(int); unsigned long mask, flags; void (*restorer)(void); };
struct k_sigaction { void *handler; unsigned long flags; void (*restorer)(void); unsigned long mask[2]; };
struct old_rlimit { unsigned long cur, max; };
struct ksysinfo {
    long uptime; unsigned long loads[3], totalram, freeram, sharedram, bufferram, totalswap, freeswap;
    unsigned short procs, pad; unsigned long totalhigh, freehigh; unsigned mem_unit; char rest[8];
};
_Static_assert(sizeof(struct ksysinfo) == 64, "sysinfo");
/* What a handler finds above its signal on a non-rt frame (asm/sigcontext.h's sigcontext_32). */
struct ksigcontext {
    unsigned gs, fs, es, ds, edi, esi, ebp, esp, ebx, edx, ecx, eax, trapno, err, eip, cs, eflags, esp_at_signal, ss;
    unsigned fpstate, oldmask, cr2;
};
_Static_assert(sizeof(struct ksigcontext) == 88, "sigcontext");
#define FPSTATE_MAGIC 110

static long long now_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}
static unsigned gs(void) { unsigned value; __asm__ volatile("mov %%gs, %0" : "=r"(value)); return value & 0xffff; }

static void identity(void) {
    SECTION("identity");
    struct utsname u;
    CHECK("uname machine", uname(&u) == 0 && !strcmp(u.machine, "i586") && !strcmp(u.sysname, "Linux"));
    CHECK("16- and 32-bit user IDs agree", syscall(24) == syscall(199) && syscall(49) == syscall(201));
    CHECK("16- and 32-bit group IDs agree", syscall(47) == syscall(200) && syscall(50) == syscall(202));
    unsigned short r16[3] = {1, 1, 1};
    unsigned r32[3] = {1, 1, 1};
    CHECK("getresuid of 16-bit IDs", syscall(165, &r16[0], &r16[1], &r16[2]) == 0 && syscall(209, &r32[0], &r32[1], &r32[2]) == 0
          && r16[0] == r32[0] && r16[1] == r32[1] && r16[2] == r32[2]);
    unsigned short groups16[64];
    gid_t groups[64];
    long count = syscall(205, 64, groups);
    CHECK("getgroups of 16-bit IDs", count >= 0 && syscall(80, 0, 0) == count && syscall(80, 64, groups16) == count
          && (count == 0 || groups16[0] == (unsigned short)groups[0]));
    CHECK("thread and process IDs", syscall(SYS_gettid) == getpid() && getppid() > 0);
    struct ksysinfo info;
    CHECK("sysinfo", syscall(116, &info) == 0 && info.uptime >= 0 && info.mem_unit >= 1 && info.procs >= 1
          && (unsigned long long)info.totalram * info.mem_unit >= 32 << 20
          && (unsigned long long)info.totalram * info.mem_unit <= 512 << 20 && info.freeram <= info.totalram);
    struct old_rlimit old;
    struct rlimit wide;
    CHECK("getrlimit of the old form", syscall(76, RLIMIT_NOFILE, &old) == 0 && old.cur == 1024 && old.max == 4096
          && syscall(76, RLIMIT_CORE, &old) == 0 && old.cur == 0x7fffffff && old.max == 0x7fffffff);
    CHECK("ugetrlimit and prlimit64", syscall(191, RLIMIT_CORE, &old) == 0 && old.cur == 0xffffffff
          && prlimit(0, RLIMIT_STACK, 0, &wide) == 0 && wide.rlim_cur == 8 << 20 && wide.rlim_max == RLIM_INFINITY);
}

static void files(void) {
    SECTION("files");
    const char *path = "/tmp/i386-file";
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0640);
    CHECK("open and write", fd >= 0 && write(fd, "hello", 5) == 5);
    long long at = -1;
    CHECK("_llseek past 4 GiB", syscall(140, fd, 1, 16, &at, SEEK_SET) == 0 && at == (1LL << 32) + 16);
    CHECK("_llseek back from there", syscall(140, fd, -2, -16, &at, SEEK_CUR) == 0 && at == 0);
    CHECK("lseek past 2 GiB overflows",
          syscall(140, fd, 0, 0x80000000ul, &at, SEEK_SET) == 0 && syscall(19, fd, 0, SEEK_CUR) == -1 && errno == EOVERFLOW);
    CHECK("lseek with a negative offset", syscall(19, fd, 3, SEEK_SET) == 3 && syscall(19, fd, -2, SEEK_CUR) == 1);
    /* A RAM file stays far below 4 GiB, so a high word shows itself by failing or finding the end. */
    CHECK("ftruncate64 joins its length words", syscall(194, fd, 4096, 0) == 0 && syscall(194, fd, 4096, 1) == -1);
    struct kstat64 st;
    memset(&st, 0xa5, sizeof st);
    CHECK("fstat64", syscall(197, fd, &st) == 0 && st.size == 4096);
    char byte = 1;
    CHECK("pread64 joins its offset words", syscall(180, fd, &byte, 1, 10, 0) == 1 && byte == 0
          && syscall(180, fd, &byte, 1, 10, 1) == 0);
    CHECK("pwrite64 and pread64", syscall(181, fd, "J", 1, 1, 0) == 1 && syscall(180, fd, &byte, 1, 1, 0) == 1 && byte == 'J');
    CHECK("truncate64", syscall(193, path, 5, 0) == 0 && syscall(197, fd, &st) == 0 && st.size == 5);
    struct statx x;
    CHECK("stat64 agrees with statx", syscall(195, path, &st) == 0 && statx(AT_FDCWD, path, 0, STATX_BASIC_STATS, &x) == 0
          && st.ino == x.stx_ino && st.ino32 == (unsigned long)x.stx_ino && st.mode == x.stx_mode && st.nlink == x.stx_nlink
          && st.uid == x.stx_uid && st.size == 5 && st.blksize == 4096 && st.blocks == 1 && x.stx_blocks == 1
          && st.mtime == (unsigned long)x.stx_mtime.tv_sec && st.mtime_nsec == x.stx_mtime.tv_nsec && (st.mode & 0777) == 0640);
    struct kstat64 at64;
    CHECK("fstatat64 and lstat64", syscall(300, AT_FDCWD, path, &at64, 0) == 0 && at64.ino == st.ino
          && syscall(196, path, &at64) == 0 && at64.ino == st.ino);
    struct kstat old;
    CHECK("stat of the old form", syscall(106, path, &old) == 0 && old.ino == (unsigned long)st.ino && old.size == 5
          && old.mode == st.mode && old.nlink == 1 && syscall(108, fd, &old) == 0 && old.size == 5);
    struct kstatfs64 fs;
    CHECK("statfs64 and fstatfs64", syscall(268, path, sizeof fs, &fs) == 0 && fs.bsize == 4096 && fs.namelen == 255
          && syscall(269, fd, sizeof fs, &fs) == 0 && fs.blocks >= fs.bfree);
    CHECK("statfs64 takes only its own size", syscall(268, path, 88, &fs) == -1 && errno == EINVAL);
    char a[2], b[3];
    struct iovec iov[2] = {{a, 2}, {b, 3}};
    CHECK("readv", lseek(fd, 0, SEEK_SET) == 0 && syscall(145, fd, iov, 2) == 5 && !memcmp(a, "hJ", 2) && !memcmp(b, "llo", 3));
    CHECK("preadv at an offset", syscall(333, fd, iov, 2, 0, 0) == 5 && syscall(333, fd, iov, 1, 3, 0) == 2 && !memcmp(a, "lo", 2));
    iov[0] = (struct iovec){"ab", 2};
    CHECK("pwritev at an offset", syscall(334, fd, iov, 1, 5, 0) == 2 && syscall(197, fd, &st) == 0 && st.size == 7);
    int pipes[2];
    long offset = 2;
    char moved[4] = {0};
    CHECK("sendfile with a 32-bit offset", pipe(pipes) == 0 && syscall(187, pipes[1], fd, &offset, 3) == 3 && offset == 5
          && read(pipes[0], moved, 3) == 3 && !memcmp(moved, "llo", 3));
    close(pipes[0]);
    close(pipes[1]);
    struct old_time times[2] = {{1000000000, 0}, {1200000000, 0}};
    CHECK("utimes with 32-bit times", syscall(271, path, times) == 0 && syscall(195, path, &st) == 0 && st.mtime == 1200000000);
    unsigned long seconds[2] = {1100000000, 1300000000};
    CHECK("utime", syscall(30, path, seconds) == 0 && syscall(195, path, &st) == 0 && st.mtime == 1300000000 && st.atime == 1100000000);
    CHECK("fchown of 16-bit IDs that are none", syscall(95, fd, 0xffff, 0xffff) == 0 && syscall(197, fd, &at64) == 0
          && at64.uid == st.uid && at64.gid == st.gid);
    /* A lock past 4 GiB, which only the 64-bit forms can say, seen by a child that the old form refuses to tell. */
    struct kflock64 lock = {F_WRLCK, SEEK_SET, (1LL << 32) + 1, 2, 0};
    CHECK("fcntl64 F_SETLK64", syscall(221, fd, 13, &lock) == 0);
    pid_t child = fork();
    if (!child) {
        struct kflock64 other = {F_WRLCK, SEEK_SET, 0, 0, 0};
        struct kflock old_form = {F_WRLCK, SEEK_SET, 0, 0, 0};
        int ok = syscall(221, fd, 12, &other) == 0 && other.type == F_WRLCK && other.start == (1LL << 32) + 1 && other.len == 2
                 && other.pid == getppid() && syscall(221, fd, 5, &old_form) == -1 && errno == EOVERFLOW
                 && syscall(55, fd, 12, &other) == -1 && errno == EINVAL;
        _exit(ok ? 0 : 1);
    }
    int status = -1;
    CHECK("fcntl64 F_GETLK64 across fork, and the old form's limits", child > 0 && waitpid(child, &status, 0) == child
          && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    struct kflock small = {F_WRLCK, SEEK_SET, 10, 5, 0};
    lock.type = F_UNLCK;
    CHECK("fcntl F_SETLK of the old form", syscall(221, fd, 13, &lock) == 0 && syscall(55, fd, 6, &small) == 0
          && (small.type = F_UNLCK, syscall(55, fd, 6, &small)) == 0);
    int dir = open("/tmp", O_RDONLY | O_DIRECTORY);
    _Alignas(8) unsigned char raw[2048];
    long length;
    int found = 0;
    while (dir >= 0 && (length = syscall(220, dir, raw, sizeof raw)) > 0)
        for (long here = 0; here < length;) {
            struct { unsigned long long ino; long long off; unsigned short reclen; unsigned char type; char name[]; } *e = (void *)(raw + here);
            found |= !strcmp(e->name, "i386-file") && e->ino == st.ino && e->type == DT_REG;
            here += e->reclen;
        }
    CHECK("getdents64", dir >= 0 && found);
    close(dir);
    close(fd);
    unlink(path);
}

static void clocks(void) {
    SECTION("time");
    struct timespec real;
    clock_gettime(CLOCK_REALTIME, &real);
    long t = 0;
    long result = syscall(13, &t);
    CHECK("time", result == t && t >= real.tv_sec && t - real.tv_sec <= 2);
    struct old_time tv, ts;
    CHECK("gettimeofday with 32-bit seconds", syscall(78, &tv, 0) == 0 && tv.sec - real.tv_sec <= 2 && tv.frac < 1000000);
    CHECK("clock_gettime with 32-bit seconds", syscall(265, CLOCK_REALTIME, &ts) == 0 && ts.sec - real.tv_sec <= 2
          && ts.frac < 1000000000);
    struct time64 t64 = {0, 0, 0x5a5a5a5a};
    CHECK("clock_gettime64", syscall(403, CLOCK_MONOTONIC, &t64) == 0 && t64.nsec < 1000000000 && t64.sec >= 0);
    CHECK("clock_getres, both forms", syscall(266, CLOCK_MONOTONIC, &ts) == 0 && ts.sec == 0 && ts.frac > 0
          && syscall(406, CLOCK_MONOTONIC, &t64) == 0 && t64.sec == 0 && t64.nsec > 0);
    long long start = now_ns();
    struct old_time sleep = {0, 20000000};
    CHECK("nanosleep with 32-bit time", syscall(162, &sleep, 0) == 0 && now_ns() - start >= 20000000);
    start = now_ns();
    /* Garbage in the padding: a 32-bit program's nanoseconds are only the low half. */
    struct time64 nap = {0, 15000000, -1};
    CHECK("clock_nanosleep_time64", syscall(407, CLOCK_MONOTONIC, 0, &nap, 0) == 0 && now_ns() - start >= 15000000);
    struct { long user, system, child_user, child_system; } ticks;
    CHECK("times", syscall(43, &ticks) > 0 && ticks.user >= 0);
    struct { struct old_time user, system; long rest[14]; } usage;
    CHECK("getrusage", syscall(77, RUSAGE_SELF, &usage) == 0 && usage.user.frac < 1000000);
    struct old_time timer[2] = {{0, 0}, {5, 0}}, before[2];
    CHECK("setitimer and getitimer with 32-bit times", syscall(104, ITIMER_REAL, timer, 0) == 0 && syscall(105, ITIMER_REAL, before) == 0
          && before[1].sec <= 5 && before[1].sec >= 4 && (timer[1].sec = 0, syscall(104, ITIMER_REAL, timer, before)) == 0
          && before[1].sec >= 4);
}

static void multiplexing(void) {
    SECTION("multiplexing");
    int pipes[2];
    CHECK("pipe", pipe(pipes) == 0 && write(pipes[1], "x", 1) == 1);
    /* A set is as many 32-bit words as its descriptors take: one for 6, three for 71, and nothing past them changes. */
    struct { unsigned words[1], guard; } low = {{1u << pipes[0]}, 0xa5a5a5a5};
    struct old_time zero = {0, 0};
    CHECK("_newselect of one word", syscall(142, pipes[0] + 1, low.words, 0, 0, &zero) == 1 && low.words[0] == 1u << pipes[0]
          && low.guard == 0xa5a5a5a5);
    int high = dup2(pipes[0], 70);
    struct { unsigned words[3], guard; } three = {{0, 0, 1u << (70 - 64)}, 0xa5a5a5a5};
    CHECK("_newselect of three words", syscall(142, high + 1, three.words, 0, 0, &zero) == 1 && three.words[2] == 1u << 6
          && three.guard == 0xa5a5a5a5);
    struct { fd_set set; unsigned guard; } r;
    FD_ZERO(&r.set);
    FD_SET(pipes[1], &r.set);
    fd_set none;
    FD_ZERO(&none);
    FD_SET(pipes[0], &none);
    char drained;
    read(pipes[0], &drained, 1);
    struct { long n; fd_set *in, *out, *except; struct old_time *timeout; } old = {high + 1, &none, &r.set, 0, &zero};
    CHECK("select of the old form", syscall(82, &old) == 1 && FD_ISSET(pipes[1], &r.set) && !FD_ISSET(pipes[0], &none));
    sigset_t mask;
    sigemptyset(&mask);
    struct { const sigset_t *set; unsigned long size; } with = {&mask, 8};
    FD_ZERO(&r.set);
    FD_SET(pipes[0], &r.set);
    struct old_time wait = {0, 10000000};
    long long start = now_ns();
    CHECK("pselect6 with a mask times out", syscall(308, pipes[0] + 1, &r.set, 0, 0, &wait, &with) == 0
          && now_ns() - start >= 10000000);
    struct time64 wait64 = {0, 0, -1};
    write(pipes[1], "y", 1);
    FD_SET(pipes[0], &r.set);
    CHECK("pselect6_time64", syscall(413, pipes[0] + 1, &r.set, 0, 0, &wait64, 0) == 1 && FD_ISSET(pipes[0], &r.set));
    struct pollfd p = {pipes[0], POLLIN, 0};
    CHECK("poll for ever when ready", syscall(168, &p, 1, -1) == 1 && p.revents == POLLIN);
    read(pipes[0], &drained, 1);
    start = now_ns();
    CHECK("poll times out", syscall(168, &p, 1, 10) == 0 && now_ns() - start >= 10000000);
    CHECK("ppoll with 32-bit time", syscall(309, &p, 1, &wait, 0, 8) == 0);
    CHECK("ppoll_time64", (wait64.nsec = 1000000, syscall(414, &p, 1, &wait64, 0, 8)) == 0);
    int queue = epoll_create1(0);
    struct epoll_event event = {EPOLLIN, {.u64 = 0x1122334455667788ull}}, got[2];
    write(pipes[1], "z", 1);
    CHECK("epoll", queue >= 0 && epoll_ctl(queue, EPOLL_CTL_ADD, pipes[0], &event) == 0 && syscall(256, queue, got, 2, 100) == 1
          && got[0].data.u64 == 0x1122334455667788ull);
    close(queue);
    close(high);
    close(pipes[0]);
    close(pipes[1]);
}

static void memory(void) {
    SECTION("memory");
    unsigned long arguments[6] = {0, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1ul, 0};
    char *anonymous = (char *)syscall(90, arguments);
    CHECK("mmap of the old form", anonymous != MAP_FAILED && anonymous[4096] == 0 && (anonymous[4096] = 7) == 7);
    arguments[5] = 100;
    CHECK("mmap of the old form takes only whole pages", syscall(90, arguments) == -1 && errno == EINVAL);
    CHECK("munmap", munmap(anonymous, 8192) == 0);
    const char *path = "/tmp/i386-pages";
    int fd = open(path, O_CREAT | O_TRUNC | O_RDWR, 0600);
    char page[4096];
    memset(page, 'A', sizeof page);
    int wrote = write(fd, page, sizeof page) == sizeof page;
    memset(page, 'B', sizeof page);
    wrote = wrote && write(fd, page, sizeof page) == sizeof page;
    char *second = (char *)syscall(192, 0, 4096, PROT_READ, MAP_SHARED, fd, 1);
    CHECK("mmap2 counts its offset in pages", wrote && second != MAP_FAILED && second[0] == 'B' && second[4095] == 'B');
    munmap(second, 4096);
    close(fd);
    unlink(path);
    char *grown = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    grown[0] = 9;
    grown = mremap(grown, 4096, 3 * 4096, MREMAP_MAYMOVE);
    CHECK("mremap", grown != MAP_FAILED && grown[0] == 9 && (grown[3 * 4096 - 1] = 1) == 1);
    CHECK("mprotect", mprotect(grown, 4096, PROT_READ) == 0 && munmap(grown, 3 * 4096) == 0);
    CHECK("addresses stay below 3 GiB", (unsigned long)&page < 0xc0000000ul && (unsigned long)malloc(1 << 20) < 0xc0000000ul);
}

static void sockets(void) {
    SECTION("sockets");
    int pair[2];
    CHECK("socketpair by its own number", syscall(360, AF_UNIX, SOCK_DGRAM, 0, pair) == 0);
    /* Two descriptors to room for both, then to room for one: unixd delivers a group whole or drops it with MSG_CTRUNC. */
    int fds[2] = {pair[0], pair[1]};
    char byte = 'R';
    struct iovec one = {&byte, 1};
    union { struct cmsghdr align; char bytes[CMSG_SPACE(2 * sizeof(int))]; } control;
    struct msghdr message = {0, 0, &one, 1, control.bytes, CMSG_SPACE(2 * sizeof(int)), 0};
    struct cmsghdr *header = CMSG_FIRSTHDR(&message);
    *header = (struct cmsghdr){CMSG_LEN(2 * sizeof(int)), SOL_SOCKET, SCM_RIGHTS};
    memcpy(CMSG_DATA(header), fds, sizeof fds);
    CHECK("sendmsg with two descriptors", syscall(370, pair[0], &message, 0) == 1 && syscall(370, pair[0], &message, 0) == 1);
    memset(&control, 0, sizeof control);
    byte = 0;
    int got[2] = {-1, -1};
    long received = syscall(372, pair[1], &message, 0);
    header = CMSG_FIRSTHDR(&message);
    if (header && header->cmsg_type == SCM_RIGHTS) memcpy(got, CMSG_DATA(header), sizeof got);
    CHECK("recvmsg narrows control messages", received == 1 && byte == 'R' && message.msg_controllen == CMSG_SPACE(2 * sizeof(int))
          && !(message.msg_flags & MSG_CTRUNC) && header->cmsg_len == CMSG_LEN(2 * sizeof(int)) && got[0] >= 0 && got[1] >= 0);
    struct stat a, b;
    CHECK("the descriptors received are the ones sent", fstat(got[0], &a) == 0 && fstat(pair[0], &b) == 0 && a.st_ino == b.st_ino
          && fstat(got[1], &a) == 0 && fstat(pair[1], &b) == 0 && a.st_ino == b.st_ino);
    close(got[0]);
    close(got[1]);
    memset(&control, 0, sizeof control);
    message.msg_controllen = CMSG_SPACE(sizeof(int));
    byte = 0;
    CHECK("recvmsg says when control messages didn't fit", syscall(372, pair[1], &message, 0) == 1 && byte == 'R'
          && (message.msg_flags & MSG_CTRUNC) && message.msg_controllen <= CMSG_SPACE(sizeof(int)));
    /* SO_RCVTIMEO of the old form: two longs. */
    unsigned long words[6] = {pair[1], SOL_SOCKET, 20, 0, 0, 0};
    struct old_time timeout = {0, 20000}, read_back = {0, 0};
    socklen_t length = sizeof read_back;
    words[3] = (unsigned long)&timeout;
    words[4] = sizeof timeout;
    CHECK("socketcall SETSOCKOPT with a 32-bit timeval", syscall(102, 14, words) == 0);
    words[3] = (unsigned long)&read_back;
    words[4] = (unsigned long)&length;
    CHECK("socketcall GETSOCKOPT gives it back", syscall(102, 15, words) == 0 && length == 8 && read_back.sec == 0
          && read_back.frac == 20000);
    long long start = now_ns();
    char nothing;
    CHECK("the receive times out", recv(pair[1], &nothing, 1, 0) == -1 && errno == EAGAIN && now_ns() - start >= 20000000);
    CHECK("socketcall refuses calls it doesn't have", syscall(102, 21, words) == -1 && errno == EINVAL);
    close(pair[0]);
    close(pair[1]);
    int server = socket(AF_UNIX, SOCK_STREAM, 0), client = socket(AF_UNIX, SOCK_STREAM, 0);
    struct sockaddr_un address = {AF_UNIX, "/tmp/i386-socket"}, name;
    socklen_t named = sizeof name;
    unlink(address.sun_path);
    CHECK("bind, listen and getsockname", server >= 0 && bind(server, (void *)&address, sizeof address) == 0
          && listen(server, 1) == 0 && getsockname(server, (void *)&name, &named) == 0 && !strcmp(name.sun_path, address.sun_path));
    int accepted = -1;
    CHECK("connect and accept", connect(client, (void *)&address, sizeof address) == 0 && (accepted = accept(server, 0, 0)) >= 0
          && send(client, "s", 1, 0) == 1 && recv(accepted, &nothing, 1, 0) == 1 && nothing == 's');
    close(accepted);
    close(client);
    close(server);
    unlink(address.sun_path);
}

static volatile int caught, caught_info, caught_code, held_own, alarms;
static volatile unsigned seen_eax, seen_gs, seen_magic, seen_oldmask, seen_trap, seen_mask_word, seen_stack_flags;
static volatile unsigned long seen_eip, seen_local;
static sigjmp_buf back;

static unsigned long mask_word(void) {
    unsigned long mask = 0;
    syscall(126, SIG_BLOCK, 0, &mask);
    return mask;
}
static void old_handler(int sig) {
    /* The sigcontext follows the signal number on the stack; reaching it from &sig is undefined, so go by the frame. */
    struct ksigcontext *context = (struct ksigcontext *)((char *)__builtin_frame_address(0) + 12);
    caught = sig;
    seen_eax = context->eax;
    seen_eip = context->eip;
    seen_gs = context->gs & 0xffff;
    seen_oldmask = context->oldmask;
    seen_magic = context->fpstate ? *(unsigned short *)(uintptr_t)(context->fpstate + FPSTATE_MAGIC) : 0;
    held_own = (mask_word() >> (sig - 1)) & 1;
    /* Fill the x87 stack: what was interrupted must get its own back. */
    __asm__ volatile("fld1; fld1; fld1; fld1; fld1; fld1; fld1; fld1; fninit" ::: "memory");
}
static void info_handler(int sig, siginfo_t *info, void *context) {
    ucontext_t *uc = context;
    caught_info = sig;
    caught_code = info->si_signo == sig ? info->si_code : -100;
    seen_eax = uc->uc_mcontext.gregs[REG_EAX];
    seen_eip = uc->uc_mcontext.gregs[REG_EIP];
    seen_trap = uc->uc_mcontext.gregs[REG_TRAPNO];
    seen_mask_word = ((unsigned long *)&uc->uc_sigmask)[0];
    seen_stack_flags = uc->uc_stack.ss_flags;
    seen_magic = uc->uc_mcontext.fpregs ? *(unsigned short *)((char *)uc->uc_mcontext.fpregs + FPSTATE_MAGIC) : 0;
    if (sig == SIGSEGV) siglongjmp(back, 1);
}
static void alarm_handler(int sig) { alarms += sig == SIGALRM; }
static void stack_handler(int sig) { volatile char local = (char)sig; seen_local = (unsigned long)&local; }

static void signals(void) {
    SECTION("signals");
    /* sigaction of the old form, without a restorer: the frame without siginfo, returning by sigreturn. */
    struct old_sigaction old = {old_handler, 0, 0, 0};
    CHECK("sigaction of the old form", syscall(67, SIGUSR1, &old, 0) == 0);
    double pi = 0;
    long result;
    __asm__ volatile("fldpi\n\tint $0x80\n\tfstpl %1" : "=a"(result), "=m"(pi) : "a"(SYS_kill), "b"(getpid()), "c"(SIGUSR1) : "memory");
    CHECK("a handler of the old form ran with its sigcontext", caught == SIGUSR1 && seen_eax == 0 && seen_eip != 0
          && seen_gs == 0x33 && seen_magic == 0xffff && held_own && seen_oldmask == 0);
    CHECK("the x87 stack survives the handler", result == 0 && pi == 3.14159265358979323846);
    CHECK("sigreturn puts the mask back", ((mask_word() >> (SIGUSR1 - 1)) & 1) == 0);
    struct old_sigaction read_back;
    CHECK("sigaction of the old form reads back", syscall(67, SIGUSR1, 0, &read_back) == 0 && read_back.handler == old_handler);
    /* rt_sigaction with SA_SIGINFO and no restorer, with SIGHUP blocked. */
    struct k_sigaction rt = {info_handler, SA_SIGINFO, 0, {0, 0}};
    sigset_t hup, previous;
    sigemptyset(&hup);
    sigaddset(&hup, SIGHUP);
    CHECK("rt_sigaction", syscall(174, SIGUSR2, &rt, 0, 8) == 0 && sigprocmask(SIG_BLOCK, &hup, &previous) == 0);
    CHECK("raise", syscall(SYS_kill, getpid(), SIGUSR2) == 0);
    CHECK("an SA_SIGINFO handler ran with siginfo and ucontext", caught_info == SIGUSR2 && caught_code == SI_USER
          && seen_eax == 0 && seen_eip != 0 && seen_mask_word == 1u << (SIGHUP - 1) && seen_stack_flags == SS_DISABLE
          && seen_magic == 0xffff);
    sigprocmask(SIG_SETMASK, &previous, 0);
    /* The old mask calls: a blocked signal waits; sigsuspend lets it through and puts the mask back. */
    unsigned long block = 1ul << (SIGUSR1 - 1), pending = 0, now = 0;
    caught = 0;
    CHECK("sigprocmask of the old form", syscall(126, SIG_BLOCK, &block, 0) == 0 && syscall(SYS_kill, getpid(), SIGUSR1) == 0
          && caught == 0 && syscall(73, &pending) == 0 && (pending & block));
    unsigned long none = 0;
    CHECK("sigsuspend of the old form", syscall(72, 0, 0, none) == -1 && errno == EINTR && caught == SIGUSR1
          && syscall(126, SIG_BLOCK, 0, &now) == 0 && (now & block));
    /* Setting the old mask leaves the real-time signals' half as it was. */
    sigset_t real_time, after;
    sigemptyset(&real_time);
    sigaddset(&real_time, SIGRTMIN + 3);
    CHECK("sigprocmask of the old form keeps the rest of the mask", sigprocmask(SIG_BLOCK, &real_time, 0) == 0
          && syscall(126, SIG_SETMASK, &none, 0) == 0 && sigprocmask(SIG_BLOCK, 0, &after) == 0
          && sigismember(&after, SIGRTMIN + 3) && !sigismember(&after, SIGUSR1));
    sigprocmask(SIG_UNBLOCK, &real_time, 0);
    /* A read that a handler with SA_RESTART interrupts starts again; without it, the read fails with EINTR. */
    for (int restart = 1; restart >= 0; restart--) {
        struct sigaction action = {.sa_handler = alarm_handler, .sa_flags = restart ? SA_RESTART : 0};
        sigaction(SIGALRM, &action, 0);
        int pipes[2];
        pipe(pipes);
        pid_t writer = fork();
        if (!writer) {
            usleep(300000);
            write(pipes[1], "w", 1);
            _exit(0);
        }
        alarms = 0;
        struct itimerval soon = {{0, 0}, {0, 50000}};
        setitimer(ITIMER_REAL, &soon, 0);
        char got = 0;
        long n = read(pipes[0], &got, 1);
        int restarted = restart ? n == 1 && got == 'w' : n == -1 && errno == EINTR;
        CHECK(restart ? "SA_RESTART restarts a read" : "without SA_RESTART a read fails with EINTR", restarted && alarms == 1);
        waitpid(writer, 0, 0);
        close(pipes[0]);
        close(pipes[1]);
    }
    /* sigaltstack. */
    static char alternate[16384];
    stack_t stack = {alternate, 0, sizeof alternate}, was;
    struct sigaction onstack = {.sa_handler = stack_handler, .sa_flags = SA_ONSTACK};
    CHECK("sigaltstack", syscall(186, &stack, &was) == 0 && was.ss_flags == SS_DISABLE && sigaction(SIGUSR2, &onstack, 0) == 0);
    raise(SIGUSR2);
    CHECK("a handler runs on the alternate stack", seen_local >= (unsigned long)alternate
          && seen_local < (unsigned long)alternate + sizeof alternate);
    stack.ss_flags = SS_DISABLE;
    syscall(186, &stack, 0);
    /* A fault, left by siglongjmp. */
    struct sigaction segv = {.sa_sigaction = info_handler, .sa_flags = SA_SIGINFO | SA_NODEFER};
    sigaction(SIGSEGV, &segv, 0);
    caught_info = 0;
    if (!sigsetjmp(back, 1)) *(volatile int *)16 = 1;
    CHECK("a page fault reaches its handler as SIGSEGV", caught_info == SIGSEGV && seen_trap == 14);
    signal(SIGSEGV, SIG_DFL);
}

static __thread int own = 1;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t turn = PTHREAD_COND_INITIALIZER;
static int total, ready;
struct worker { int index, tid, gs, own; void *tls; unsigned base; };

static void *work(void *argument) {
    struct worker *w = argument;
    own = w->index * 10;
    w->tls = &own;
    w->tid = syscall(SYS_gettid);
    w->gs = gs();
    struct user_desc desc = {.entry_number = 6};
    w->base = syscall(244, &desc) == 0 ? desc.base_addr : 0;
    for (int i = 0; i < 1000; i++) {
        pthread_mutex_lock(&lock);
        total++;
        pthread_mutex_unlock(&lock);
    }
    pthread_mutex_lock(&lock);
    ready++;
    pthread_cond_broadcast(&turn);
    pthread_mutex_unlock(&lock);
    w->own = own;
    return (void *)(long)w->index;
}

static void threads(void) {
    SECTION("threads");
    CHECK("the main thread's TLS selector", gs() == 0x33);
    struct user_desc mine = {.entry_number = 6};
    CHECK("get_thread_area", syscall(244, &mine) == 0 && mine.base_addr == (unsigned)pthread_self() && mine.limit == 0xfffff
          && mine.seg_32bit && mine.limit_in_pages && mine.useable);
    struct user_desc again = mine;
    again.entry_number = -1;
    CHECK("set_thread_area gives a program asking for any entry the TLS one", syscall(243, &again) == 0 && again.entry_number == 6
          && gs() == 0x33 && own == 1);
    again.entry_number = 7;
    CHECK("set_thread_area refuses another entry", syscall(243, &again) == -1 && errno == EINVAL);
    pthread_t t[4];
    struct worker w[4];
    int made = 1;
    for (int i = 0; i < 4; i++) {
        w[i] = (struct worker){.index = i + 1};
        made &= pthread_create(&t[i], 0, work, &w[i]) == 0;
    }
    pthread_mutex_lock(&lock);
    while (made && ready < 4) pthread_cond_wait(&turn, &lock);
    pthread_mutex_unlock(&lock);
    int joined = 1, distinct = 1;
    for (int i = 0; i < 4; i++) {
        void *value = 0;
        joined &= pthread_join(t[i], &value) == 0 && value == (void *)(long)(i + 1);
        distinct &= w[i].tid != getpid() && w[i].gs == 0x33 && w[i].own == (i + 1) * 10 && w[i].tls != &own
                    && w[i].base == (unsigned)t[i];
        for (int j = 0; j < i; j++) distinct &= w[i].tid != w[j].tid && w[i].tls != w[j].tls;
    }
    CHECK("four threads, a mutex and a condition", made && joined && total == 4000);
    CHECK("each thread has its own ID, TLS and descriptor base", distinct && own == 1);
    int word = 0;
    long long start = now_ns();
    struct old_time wait = {0, 20000000};
    CHECK("futex with a 32-bit timeout", syscall(240, &word, FUTEX_WAIT_PRIVATE, 0, &wait) == -1 && errno == ETIMEDOUT
          && now_ns() - start >= 20000000);
    struct time64 wait64 = {0, 10000000, -1};
    start = now_ns();
    CHECK("futex_time64", syscall(422, &word, FUTEX_WAIT_PRIVATE, 0, &wait64) == -1 && errno == ETIMEDOUT
          && now_ns() - start >= 10000000);
    CHECK("futex wakes nobody", syscall(240, &word, FUTEX_WAKE_PRIVATE, 1) == 0);
}

static void processes(void) {
    SECTION("processes");
    pid_t child = fork();
    if (!child) _exit(42);
    int status = 0;
    CHECK("waitpid", child > 0 && syscall(7, child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 42);
    child = fork();
    if (!child) {
        for (volatile int i = 0; i < 1000000; i++);
        _exit(3);
    }
    struct { struct old_time user, system; long rest[14]; } usage;
    memset(&usage, 0xa5, sizeof usage);
    CHECK("wait4 with its rusage", syscall(114, child, &status, 0, &usage) == child && WEXITSTATUS(status) == 3
          && usage.user.frac >= 0 && usage.user.frac < 1000000);
    child = vfork();
    if (!child) _exit(5);
    CHECK("vfork", child > 0 && waitpid(child, &status, 0) == child && WEXITSTATUS(status) == 5);
    siginfo_t info;
    child = fork();
    if (!child) _exit(6);
    memset(&info, 0, sizeof info);
    CHECK("waitid", waitid(P_PID, child, &info, WEXITED) == 0 && info.si_pid == child && info.si_status == 6
          && info.si_code == CLD_EXITED);
}

int main(void) {
    setbuf(stdout, 0);
    identity();
    files();
    clocks();
    multiplexing();
    memory();
    sockets();
    signals();
    threads();
    processes();
    printf("i386-test: %s failures=%d\n", failures ? "FAILED" : "PASSED", failures);
    return failures != 0;
}
