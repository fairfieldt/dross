/* What unixd's conversion for 32-bit x86 programs (user/unixd/src/compat/linux/i386) takes as given about Linux:
 * the size of each structure such a program passes, where its fields are and how wide, the same for the x86-64
 * forms unixd's shared handlers take, and the numbers of the system calls in both. unixd's tests read the lines
 * below and hold its tables to them; i386-layout.sh holds the lines to the headers, by compiling this file for both
 * kinds of program. Nothing here runs.
 *
 * GUEST lines are checked when compiling for i386 and SHARED lines for x86-64; BOTH lines hold for each.
 * AT gives a field's offset and width, OFFSET its offset where the header's width is not the kernel's. */
#include <stddef.h>
#define SIZE(type, bytes) _Static_assert(sizeof(type) == (bytes), "sizeof(" #type ")")
#define AT(type, field, offset, bytes) \
    _Static_assert(offsetof(type, field) == (offset) && sizeof(((type *)0)->field) == (bytes), #type "." #field)
#define OFFSET(type, field, offset) _Static_assert(offsetof(type, field) == (offset), #type "." #field)
#define VALUE(name, value) _Static_assert((name) == (value), #name)
#define NUMBER(name, number) _Static_assert(__NR_##name == (number), #name)
#define BOTH(check) check
#ifdef __i386__
#define GUEST(check) check
#define SHARED(check) _Static_assert(1, "")
#elif defined(__x86_64__)
#define GUEST(check) _Static_assert(1, "")
#define SHARED(check) check
#else
#error Compile for i386 or x86-64.
#endif
/* A call unixd passes to the shared handler as it is: its name and number on i386, then on x86-64. */
#define CALL(guest, guest_number, shared, shared_number) \
    GUEST(NUMBER(guest, guest_number)); \
    SHARED(NUMBER(shared, shared_number))

#ifdef LIBC
/* What the kernel's own headers don't describe for a program: these come from musl's. */
#define _GNU_SOURCE
#include <dirent.h>
#include <net/if.h>
#include <netinet/in.h>
#include <netpacket/packet.h>
#include <signal.h>
#include <sys/socket.h>
#include <sys/un.h>
#define hidden
#include "ksigaction.h"

GUEST(SIZE(struct k_sigaction, 20));
GUEST(AT(struct k_sigaction, handler, 0, 4));
GUEST(AT(struct k_sigaction, flags, 4, 4));
GUEST(AT(struct k_sigaction, restorer, 8, 4));
GUEST(AT(struct k_sigaction, mask, 12, 8));
SHARED(SIZE(struct k_sigaction, 32));
SHARED(AT(struct k_sigaction, handler, 0, 8));
SHARED(AT(struct k_sigaction, flags, 8, 8));
SHARED(AT(struct k_sigaction, restorer, 16, 8));
SHARED(AT(struct k_sigaction, mask, 24, 8));

GUEST(SIZE(struct msghdr, 28));
GUEST(AT(struct msghdr, msg_name, 0, 4));
GUEST(AT(struct msghdr, msg_namelen, 4, 4));
GUEST(AT(struct msghdr, msg_iov, 8, 4));
GUEST(AT(struct msghdr, msg_iovlen, 12, 4));
GUEST(AT(struct msghdr, msg_control, 16, 4));
GUEST(AT(struct msghdr, msg_controllen, 20, 4));
GUEST(AT(struct msghdr, msg_flags, 24, 4));
/* musl splits the kernel's 64-bit counts into a 32-bit field and padding. */
SHARED(SIZE(struct msghdr, 56));
SHARED(AT(struct msghdr, msg_name, 0, 8));
SHARED(AT(struct msghdr, msg_namelen, 8, 4));
SHARED(AT(struct msghdr, msg_iov, 16, 8));
SHARED(OFFSET(struct msghdr, msg_iovlen, 24));
SHARED(AT(struct msghdr, msg_control, 32, 8));
SHARED(OFFSET(struct msghdr, msg_controllen, 40));
SHARED(AT(struct msghdr, msg_flags, 48, 4));

GUEST(SIZE(struct cmsghdr, 12));
GUEST(AT(struct cmsghdr, cmsg_len, 0, 4));
GUEST(AT(struct cmsghdr, cmsg_level, 4, 4));
GUEST(AT(struct cmsghdr, cmsg_type, 8, 4));
GUEST(VALUE(CMSG_LEN(4), 16));
GUEST(VALUE(CMSG_SPACE(1), 16));
SHARED(SIZE(struct cmsghdr, 16));
SHARED(OFFSET(struct cmsghdr, cmsg_len, 0));
SHARED(AT(struct cmsghdr, cmsg_level, 8, 4));
SHARED(AT(struct cmsghdr, cmsg_type, 12, 4));
SHARED(VALUE(CMSG_LEN(4), 20));
SHARED(VALUE(CMSG_SPACE(1), 24));

GUEST(SIZE(struct mmsghdr, 32));
GUEST(AT(struct mmsghdr, msg_len, 28, 4));
SHARED(SIZE(struct mmsghdr, 64));
SHARED(AT(struct mmsghdr, msg_len, 56, 4));

GUEST(SIZE(struct ifreq, 32));
GUEST(AT(struct ifreq, ifr_name, 0, 16));
GUEST(AT(struct ifreq, ifr_ifru, 16, 16));
SHARED(SIZE(struct ifreq, 40));
SHARED(AT(struct ifreq, ifr_name, 0, 16));
SHARED(AT(struct ifreq, ifr_ifru, 16, 24));

/* What a program passes as the shared handlers take it. */
BOTH(AT(struct dirent, d_ino, 0, 8));
BOTH(AT(struct dirent, d_off, 8, 8));
BOTH(AT(struct dirent, d_reclen, 16, 2));
BOTH(AT(struct dirent, d_type, 18, 1));
BOTH(OFFSET(struct dirent, d_name, 19));
BOTH(SIZE(struct sockaddr_in, 16));
BOTH(SIZE(struct sockaddr_in6, 28));
BOTH(SIZE(struct sockaddr_un, 110));
BOTH(SIZE(struct sockaddr_ll, 20));
BOTH(SIZE(struct linger, 8));
BOTH(SIZE(struct ucred, 12));
#else
#include <asm/fcntl.h>
#include <asm/ldt.h>
#include <asm/sigcontext.h>
#include <asm/siginfo.h>
#include <asm/signal.h>
#include <asm/socket.h>
#include <asm/stat.h>
#include <asm/statfs.h>
#include <asm/termbits.h>
#include <asm/termios.h>
#include <asm/ucontext.h>
#include <asm/unistd.h>
#include <linux/eventpoll.h>
#include <linux/futex.h>
#include <linux/poll.h>
#include <linux/resource.h>
#include <linux/sched.h>
#include <linux/stat.h>
#include <linux/sysinfo.h>
#include <linux/time.h>
#include <linux/time_types.h>
#include <linux/times.h>
#include <linux/uio.h>
#include <linux/utime.h>
#include <linux/utsname.h>

GUEST(SIZE(long, 4));
GUEST(SIZE(void *, 4));
SHARED(SIZE(long, 8));

/* stat64, lstat64, fstat64 and fstatat64. */
GUEST(SIZE(struct stat64, 96));
GUEST(AT(struct stat64, st_dev, 0, 8));
GUEST(AT(struct stat64, __st_ino, 12, 4));
GUEST(AT(struct stat64, st_mode, 16, 4));
GUEST(AT(struct stat64, st_nlink, 20, 4));
GUEST(AT(struct stat64, st_uid, 24, 4));
GUEST(AT(struct stat64, st_gid, 28, 4));
GUEST(AT(struct stat64, st_rdev, 32, 8));
GUEST(AT(struct stat64, st_size, 44, 8));
GUEST(AT(struct stat64, st_blksize, 52, 4));
GUEST(AT(struct stat64, st_blocks, 56, 8));
GUEST(AT(struct stat64, st_atime, 64, 4));
GUEST(AT(struct stat64, st_atime_nsec, 68, 4));
GUEST(AT(struct stat64, st_mtime, 72, 4));
GUEST(AT(struct stat64, st_mtime_nsec, 76, 4));
GUEST(AT(struct stat64, st_ctime, 80, 4));
GUEST(AT(struct stat64, st_ctime_nsec, 84, 4));
GUEST(AT(struct stat64, st_ino, 88, 8));
/* stat, lstat and fstat. */
GUEST(SIZE(struct stat, 64));
GUEST(AT(struct stat, st_dev, 0, 4));
GUEST(AT(struct stat, st_ino, 4, 4));
GUEST(AT(struct stat, st_mode, 8, 2));
GUEST(AT(struct stat, st_nlink, 10, 2));
GUEST(AT(struct stat, st_uid, 12, 2));
GUEST(AT(struct stat, st_gid, 14, 2));
GUEST(AT(struct stat, st_rdev, 16, 4));
GUEST(AT(struct stat, st_size, 20, 4));
GUEST(AT(struct stat, st_blksize, 24, 4));
GUEST(AT(struct stat, st_blocks, 28, 4));
GUEST(AT(struct stat, st_atime, 32, 4));
GUEST(AT(struct stat, st_atime_nsec, 36, 4));
GUEST(AT(struct stat, st_mtime, 40, 4));
GUEST(AT(struct stat, st_mtime_nsec, 44, 4));
GUEST(AT(struct stat, st_ctime, 48, 4));
GUEST(AT(struct stat, st_ctime_nsec, 52, 4));
SHARED(SIZE(struct stat, 144));
SHARED(AT(struct stat, st_dev, 0, 8));
SHARED(AT(struct stat, st_ino, 8, 8));
SHARED(AT(struct stat, st_nlink, 16, 8));
SHARED(AT(struct stat, st_mode, 24, 4));
SHARED(AT(struct stat, st_uid, 28, 4));
SHARED(AT(struct stat, st_gid, 32, 4));
SHARED(AT(struct stat, st_rdev, 40, 8));
SHARED(AT(struct stat, st_size, 48, 8));
SHARED(AT(struct stat, st_blksize, 56, 8));
SHARED(AT(struct stat, st_blocks, 64, 8));
SHARED(AT(struct stat, st_atime, 72, 8));
SHARED(AT(struct stat, st_atime_nsec, 80, 8));
SHARED(AT(struct stat, st_mtime, 88, 8));
SHARED(AT(struct stat, st_mtime_nsec, 96, 8));
SHARED(AT(struct stat, st_ctime, 104, 8));
SHARED(AT(struct stat, st_ctime_nsec, 112, 8));

GUEST(SIZE(struct statfs, 64));
GUEST(AT(struct statfs, f_type, 0, 4));
GUEST(AT(struct statfs, f_bsize, 4, 4));
GUEST(AT(struct statfs, f_blocks, 8, 4));
GUEST(AT(struct statfs, f_bfree, 12, 4));
GUEST(AT(struct statfs, f_bavail, 16, 4));
GUEST(AT(struct statfs, f_files, 20, 4));
GUEST(AT(struct statfs, f_ffree, 24, 4));
GUEST(AT(struct statfs, f_fsid, 28, 8));
GUEST(AT(struct statfs, f_namelen, 36, 4));
GUEST(AT(struct statfs, f_frsize, 40, 4));
GUEST(AT(struct statfs, f_flags, 44, 4));
GUEST(SIZE(struct statfs64, 84));
GUEST(AT(struct statfs64, f_type, 0, 4));
GUEST(AT(struct statfs64, f_bsize, 4, 4));
GUEST(AT(struct statfs64, f_blocks, 8, 8));
GUEST(AT(struct statfs64, f_bfree, 16, 8));
GUEST(AT(struct statfs64, f_bavail, 24, 8));
GUEST(AT(struct statfs64, f_files, 32, 8));
GUEST(AT(struct statfs64, f_ffree, 40, 8));
GUEST(AT(struct statfs64, f_fsid, 48, 8));
GUEST(AT(struct statfs64, f_namelen, 56, 4));
GUEST(AT(struct statfs64, f_frsize, 60, 4));
GUEST(AT(struct statfs64, f_flags, 64, 4));
SHARED(SIZE(struct statfs, 120));
SHARED(AT(struct statfs, f_type, 0, 8));
SHARED(AT(struct statfs, f_bsize, 8, 8));
SHARED(AT(struct statfs, f_blocks, 16, 8));
SHARED(AT(struct statfs, f_bfree, 24, 8));
SHARED(AT(struct statfs, f_bavail, 32, 8));
SHARED(AT(struct statfs, f_files, 40, 8));
SHARED(AT(struct statfs, f_ffree, 48, 8));
SHARED(AT(struct statfs, f_fsid, 56, 8));
SHARED(AT(struct statfs, f_namelen, 64, 8));
SHARED(AT(struct statfs, f_frsize, 72, 8));
SHARED(AT(struct statfs, f_flags, 80, 8));

/* Times before the 64-bit calls: a long for each part. */
GUEST(SIZE(struct __kernel_old_timespec, 8));
GUEST(AT(struct __kernel_old_timespec, tv_sec, 0, 4));
GUEST(AT(struct __kernel_old_timespec, tv_nsec, 4, 4));
GUEST(SIZE(struct __kernel_old_timeval, 8));
GUEST(AT(struct __kernel_old_timeval, tv_sec, 0, 4));
GUEST(AT(struct __kernel_old_timeval, tv_usec, 4, 4));
GUEST(SIZE(struct itimerspec, 16));
GUEST(AT(struct itimerspec, it_interval.tv_sec, 0, 4));
GUEST(AT(struct itimerspec, it_interval.tv_nsec, 4, 4));
GUEST(AT(struct itimerspec, it_value.tv_sec, 8, 4));
GUEST(AT(struct itimerspec, it_value.tv_nsec, 12, 4));
GUEST(SIZE(struct __kernel_old_itimerval, 16));
GUEST(AT(struct __kernel_old_itimerval, it_interval.tv_sec, 0, 4));
GUEST(AT(struct __kernel_old_itimerval, it_interval.tv_usec, 4, 4));
GUEST(AT(struct __kernel_old_itimerval, it_value.tv_sec, 8, 4));
GUEST(AT(struct __kernel_old_itimerval, it_value.tv_usec, 12, 4));
GUEST(SIZE(struct utimbuf, 8));
GUEST(AT(struct utimbuf, actime, 0, 4));
GUEST(AT(struct utimbuf, modtime, 4, 4));
/* The 64-bit forms are the same in both, but a 32-bit kernel takes only the low half of the nanoseconds: a
 * program's own structure may have padding there, which it need not clear. */
BOTH(SIZE(struct __kernel_timespec, 16));
BOTH(AT(struct __kernel_timespec, tv_sec, 0, 8));
BOTH(AT(struct __kernel_timespec, tv_nsec, 8, 8));
BOTH(SIZE(struct __kernel_itimerspec, 32));
BOTH(AT(struct __kernel_itimerspec, it_interval.tv_sec, 0, 8));
BOTH(AT(struct __kernel_itimerspec, it_interval.tv_nsec, 8, 8));
BOTH(AT(struct __kernel_itimerspec, it_value.tv_sec, 16, 8));
BOTH(AT(struct __kernel_itimerspec, it_value.tv_nsec, 24, 8));
BOTH(SIZE(struct __kernel_sock_timeval, 16));
SHARED(SIZE(struct __kernel_old_timeval, 16));
SHARED(AT(struct __kernel_old_timeval, tv_sec, 0, 8));
SHARED(AT(struct __kernel_old_timeval, tv_usec, 8, 8));
SHARED(SIZE(struct __kernel_old_itimerval, 32));
SHARED(AT(struct __kernel_old_itimerval, it_interval.tv_sec, 0, 8));
SHARED(AT(struct __kernel_old_itimerval, it_interval.tv_usec, 8, 8));
SHARED(AT(struct __kernel_old_itimerval, it_value.tv_sec, 16, 8));
SHARED(AT(struct __kernel_old_itimerval, it_value.tv_usec, 24, 8));

GUEST(SIZE(struct rusage, 72));
GUEST(AT(struct rusage, ru_utime.tv_sec, 0, 4));
GUEST(AT(struct rusage, ru_utime.tv_usec, 4, 4));
GUEST(AT(struct rusage, ru_stime.tv_sec, 8, 4));
GUEST(AT(struct rusage, ru_stime.tv_usec, 12, 4));
GUEST(AT(struct rusage, ru_maxrss, 16, 4));
GUEST(AT(struct rusage, ru_ixrss, 20, 4));
GUEST(AT(struct rusage, ru_idrss, 24, 4));
GUEST(AT(struct rusage, ru_isrss, 28, 4));
GUEST(AT(struct rusage, ru_minflt, 32, 4));
GUEST(AT(struct rusage, ru_majflt, 36, 4));
GUEST(AT(struct rusage, ru_nswap, 40, 4));
GUEST(AT(struct rusage, ru_inblock, 44, 4));
GUEST(AT(struct rusage, ru_oublock, 48, 4));
GUEST(AT(struct rusage, ru_msgsnd, 52, 4));
GUEST(AT(struct rusage, ru_msgrcv, 56, 4));
GUEST(AT(struct rusage, ru_nsignals, 60, 4));
GUEST(AT(struct rusage, ru_nvcsw, 64, 4));
GUEST(AT(struct rusage, ru_nivcsw, 68, 4));
SHARED(SIZE(struct rusage, 144));
SHARED(AT(struct rusage, ru_utime.tv_sec, 0, 8));
SHARED(AT(struct rusage, ru_utime.tv_usec, 8, 8));
SHARED(AT(struct rusage, ru_stime.tv_sec, 16, 8));
SHARED(AT(struct rusage, ru_stime.tv_usec, 24, 8));
SHARED(AT(struct rusage, ru_maxrss, 32, 8));
SHARED(AT(struct rusage, ru_ixrss, 40, 8));
SHARED(AT(struct rusage, ru_idrss, 48, 8));
SHARED(AT(struct rusage, ru_isrss, 56, 8));
SHARED(AT(struct rusage, ru_minflt, 64, 8));
SHARED(AT(struct rusage, ru_majflt, 72, 8));
SHARED(AT(struct rusage, ru_nswap, 80, 8));
SHARED(AT(struct rusage, ru_inblock, 88, 8));
SHARED(AT(struct rusage, ru_oublock, 96, 8));
SHARED(AT(struct rusage, ru_msgsnd, 104, 8));
SHARED(AT(struct rusage, ru_msgrcv, 112, 8));
SHARED(AT(struct rusage, ru_nsignals, 120, 8));
SHARED(AT(struct rusage, ru_nvcsw, 128, 8));
SHARED(AT(struct rusage, ru_nivcsw, 136, 8));

GUEST(SIZE(struct rlimit, 8));
GUEST(AT(struct rlimit, rlim_cur, 0, 4));
GUEST(AT(struct rlimit, rlim_max, 4, 4));
SHARED(SIZE(struct rlimit, 16));
SHARED(AT(struct rlimit, rlim_cur, 0, 8));
SHARED(AT(struct rlimit, rlim_max, 8, 8));
BOTH(SIZE(struct rlimit64, 16));

GUEST(SIZE(struct sysinfo, 64));
GUEST(AT(struct sysinfo, uptime, 0, 4));
GUEST(AT(struct sysinfo, loads[0], 4, 4));
GUEST(AT(struct sysinfo, loads[1], 8, 4));
GUEST(AT(struct sysinfo, loads[2], 12, 4));
GUEST(AT(struct sysinfo, totalram, 16, 4));
GUEST(AT(struct sysinfo, freeram, 20, 4));
GUEST(AT(struct sysinfo, sharedram, 24, 4));
GUEST(AT(struct sysinfo, bufferram, 28, 4));
GUEST(AT(struct sysinfo, totalswap, 32, 4));
GUEST(AT(struct sysinfo, freeswap, 36, 4));
GUEST(AT(struct sysinfo, procs, 40, 2));
GUEST(AT(struct sysinfo, totalhigh, 44, 4));
GUEST(AT(struct sysinfo, freehigh, 48, 4));
GUEST(AT(struct sysinfo, mem_unit, 52, 4));
SHARED(SIZE(struct sysinfo, 112));
SHARED(AT(struct sysinfo, uptime, 0, 8));
SHARED(AT(struct sysinfo, loads[0], 8, 8));
SHARED(AT(struct sysinfo, loads[1], 16, 8));
SHARED(AT(struct sysinfo, loads[2], 24, 8));
SHARED(AT(struct sysinfo, totalram, 32, 8));
SHARED(AT(struct sysinfo, freeram, 40, 8));
SHARED(AT(struct sysinfo, sharedram, 48, 8));
SHARED(AT(struct sysinfo, bufferram, 56, 8));
SHARED(AT(struct sysinfo, totalswap, 64, 8));
SHARED(AT(struct sysinfo, freeswap, 72, 8));
SHARED(AT(struct sysinfo, procs, 80, 2));
SHARED(AT(struct sysinfo, totalhigh, 88, 8));
SHARED(AT(struct sysinfo, freehigh, 96, 8));
SHARED(AT(struct sysinfo, mem_unit, 104, 4));

GUEST(SIZE(struct tms, 16));
GUEST(AT(struct tms, tms_utime, 0, 4));
GUEST(AT(struct tms, tms_stime, 4, 4));
GUEST(AT(struct tms, tms_cutime, 8, 4));
GUEST(AT(struct tms, tms_cstime, 12, 4));
SHARED(SIZE(struct tms, 32));
SHARED(AT(struct tms, tms_utime, 0, 8));
SHARED(AT(struct tms, tms_stime, 8, 8));
SHARED(AT(struct tms, tms_cutime, 16, 8));
SHARED(AT(struct tms, tms_cstime, 24, 8));

/* What sigaction (67) takes. rt_sigaction's form is musl's k_sigaction, above. */
GUEST(SIZE(struct sigaction, 16));
GUEST(AT(struct sigaction, sa_handler, 0, 4));
GUEST(AT(struct sigaction, sa_mask, 4, 4));
GUEST(AT(struct sigaction, sa_flags, 8, 4));
GUEST(AT(struct sigaction, sa_restorer, 12, 4));
SHARED(SIZE(struct sigaction, 32));
SHARED(AT(struct sigaction, sa_handler, 0, 8));
SHARED(AT(struct sigaction, sa_flags, 8, 8));
SHARED(AT(struct sigaction, sa_restorer, 16, 8));
SHARED(AT(struct sigaction, sa_mask, 24, 8));
BOTH(VALUE(SA_SIGINFO, 4));
BOTH(VALUE(SA_RESTORER, 0x04000000));
BOTH(VALUE(SA_ONSTACK, 0x08000000));

GUEST(SIZE(stack_t, 12));
GUEST(AT(stack_t, ss_sp, 0, 4));
GUEST(AT(stack_t, ss_flags, 4, 4));
GUEST(AT(stack_t, ss_size, 8, 4));
SHARED(SIZE(stack_t, 24));
SHARED(AT(stack_t, ss_sp, 0, 8));
SHARED(AT(stack_t, ss_flags, 8, 4));
SHARED(AT(stack_t, ss_size, 16, 8));

BOTH(SIZE(siginfo_t, 128));
BOTH(AT(siginfo_t, si_signo, 0, 4));
BOTH(AT(siginfo_t, si_errno, 4, 4));
BOTH(AT(siginfo_t, si_code, 8, 4));
GUEST(AT(siginfo_t, si_pid, 12, 4));
GUEST(AT(siginfo_t, si_uid, 16, 4));
GUEST(AT(siginfo_t, si_status, 20, 4));
GUEST(AT(siginfo_t, si_utime, 24, 4));
GUEST(AT(siginfo_t, si_stime, 28, 4));
SHARED(AT(siginfo_t, si_pid, 16, 4));
SHARED(AT(siginfo_t, si_uid, 20, 4));
SHARED(AT(siginfo_t, si_status, 24, 4));
SHARED(AT(siginfo_t, si_utime, 32, 8));
SHARED(AT(siginfo_t, si_stime, 40, 8));

/* What a handler finds on its stack. */
GUEST(SIZE(struct sigcontext, 88));
GUEST(OFFSET(struct sigcontext, gs, 0));
GUEST(OFFSET(struct sigcontext, fs, 4));
GUEST(OFFSET(struct sigcontext, es, 8));
GUEST(OFFSET(struct sigcontext, ds, 12));
GUEST(AT(struct sigcontext, edi, 16, 4));
GUEST(AT(struct sigcontext, esi, 20, 4));
GUEST(AT(struct sigcontext, ebp, 24, 4));
GUEST(AT(struct sigcontext, esp, 28, 4));
GUEST(AT(struct sigcontext, ebx, 32, 4));
GUEST(AT(struct sigcontext, edx, 36, 4));
GUEST(AT(struct sigcontext, ecx, 40, 4));
GUEST(AT(struct sigcontext, eax, 44, 4));
GUEST(AT(struct sigcontext, trapno, 48, 4));
GUEST(AT(struct sigcontext, err, 52, 4));
GUEST(AT(struct sigcontext, eip, 56, 4));
GUEST(OFFSET(struct sigcontext, cs, 60));
GUEST(AT(struct sigcontext, eflags, 64, 4));
GUEST(AT(struct sigcontext, esp_at_signal, 68, 4));
GUEST(OFFSET(struct sigcontext, ss, 72));
GUEST(AT(struct sigcontext, fpstate, 76, 4));
GUEST(AT(struct sigcontext, oldmask, 80, 4));
GUEST(AT(struct sigcontext, cr2, 84, 4));
/* The x87 state FNSAVE stores is the first 108 bytes. */
GUEST(SIZE(struct _fpstate, 624));
GUEST(AT(struct _fpstate, cw, 0, 4));
GUEST(AT(struct _fpstate, sw, 4, 4));
GUEST(AT(struct _fpstate, tag, 8, 4));
GUEST(AT(struct _fpstate, _st, 28, 80));
GUEST(AT(struct _fpstate, status, 108, 2));
GUEST(AT(struct _fpstate, magic, 110, 2));
/* A program's signal set here is the first of the kernel's two words: the kernel's own structure ends in both. */
GUEST(SIZE(struct ucontext, 112));
GUEST(AT(struct ucontext, uc_flags, 0, 4));
GUEST(AT(struct ucontext, uc_link, 4, 4));
GUEST(AT(struct ucontext, uc_stack, 8, 12));
GUEST(AT(struct ucontext, uc_mcontext, 20, 88));
GUEST(OFFSET(struct ucontext, uc_sigmask, 108));

GUEST(SIZE(struct iovec, 8));
GUEST(AT(struct iovec, iov_base, 0, 4));
GUEST(AT(struct iovec, iov_len, 4, 4));
SHARED(SIZE(struct iovec, 16));
SHARED(AT(struct iovec, iov_base, 0, 8));
SHARED(AT(struct iovec, iov_len, 8, 8));

GUEST(SIZE(struct flock, 16));
GUEST(AT(struct flock, l_type, 0, 2));
GUEST(AT(struct flock, l_whence, 2, 2));
GUEST(AT(struct flock, l_start, 4, 4));
GUEST(AT(struct flock, l_len, 8, 4));
GUEST(AT(struct flock, l_pid, 12, 4));
GUEST(SIZE(struct flock64, 24));
GUEST(AT(struct flock64, l_type, 0, 2));
GUEST(AT(struct flock64, l_whence, 2, 2));
GUEST(AT(struct flock64, l_start, 4, 8));
GUEST(AT(struct flock64, l_len, 12, 8));
GUEST(AT(struct flock64, l_pid, 20, 4));
SHARED(SIZE(struct flock, 32));
SHARED(AT(struct flock, l_type, 0, 2));
SHARED(AT(struct flock, l_whence, 2, 2));
SHARED(AT(struct flock, l_start, 8, 8));
SHARED(AT(struct flock, l_len, 16, 8));
SHARED(AT(struct flock, l_pid, 24, 4));
BOTH(VALUE(F_GETLK, 5));
BOTH(VALUE(F_SETLK, 6));
BOTH(VALUE(F_SETLKW, 7));
GUEST(VALUE(F_GETLK64, 12));
GUEST(VALUE(F_SETLK64, 13));
GUEST(VALUE(F_SETLKW64, 14));
BOTH(VALUE(F_OFD_GETLK, 36));
BOTH(VALUE(F_OFD_SETLK, 37));
BOTH(VALUE(F_OFD_SETLKW, 38));

GUEST(SIZE(struct user_desc, 16));
GUEST(AT(struct user_desc, entry_number, 0, 4));
GUEST(AT(struct user_desc, base_addr, 4, 4));
GUEST(AT(struct user_desc, limit, 8, 4));

/* What a program passes as the shared handlers take it. */
BOTH(SIZE(struct epoll_event, 12));
BOTH(AT(struct epoll_event, data, 4, 8));
BOTH(SIZE(struct pollfd, 8));
BOTH(SIZE(struct termios, 36));
BOTH(SIZE(struct termios2, 44));
BOTH(SIZE(struct winsize, 8));
BOTH(SIZE(struct statx, 256));
BOTH(SIZE(struct new_utsname, 390));
BOTH(SIZE(__kernel_loff_t, 8));
BOTH(VALUE(O_DIRECT, 040000));
BOTH(VALUE(O_LARGEFILE, 0100000));
BOTH(VALUE(O_DIRECTORY, 0200000));
BOTH(VALUE(O_NOFOLLOW, 0400000));
BOTH(VALUE(O_CLOEXEC, 02000000));
BOTH(VALUE(SOL_SOCKET, 1));
BOTH(VALUE(SO_RCVTIMEO_OLD, 20));
BOTH(VALUE(SO_SNDTIMEO_OLD, 21));
BOTH(VALUE(SO_RCVTIMEO_NEW, 66));
BOTH(VALUE(SO_SNDTIMEO_NEW, 67));
BOTH(VALUE(TCGETS, 0x5401));
BOTH(VALUE(TIOCGWINSZ, 0x5413));
BOTH(VALUE(FIONBIO, 0x5421));
BOTH(VALUE(CLONE_VM, 0x100));
BOTH(VALUE(CLONE_THREAD, 0x10000));
BOTH(VALUE(CLONE_SETTLS, 0x80000));
BOTH(VALUE(FUTEX_WAIT, 0));
BOTH(VALUE(FUTEX_WAIT_BITSET, 9));
BOTH(VALUE(FUTEX_CMD_MASK, ~(128 | 256)));

/* Calls passed on as they are. */
CALL(exit, 1, exit, 60);
CALL(fork, 2, fork, 57);
CALL(read, 3, read, 0);
CALL(write, 4, write, 1);
CALL(open, 5, open, 2);
CALL(close, 6, close, 3);
CALL(creat, 8, creat, 85);
CALL(link, 9, link, 86);
CALL(unlink, 10, unlink, 87);
CALL(chdir, 12, chdir, 80);
CALL(mknod, 14, mknod, 133);
CALL(chmod, 15, chmod, 90);
CALL(getpid, 20, getpid, 39);
CALL(mount, 21, mount, 165);
CALL(alarm, 27, alarm, 37);
CALL(pause, 29, pause, 34);
CALL(access, 33, access, 21);
CALL(sync, 36, sync, 162);
CALL(kill, 37, kill, 62);
CALL(rename, 38, rename, 82);
CALL(mkdir, 39, mkdir, 83);
CALL(rmdir, 40, rmdir, 84);
CALL(dup, 41, dup, 32);
CALL(pipe, 42, pipe, 22);
CALL(brk, 45, brk, 12);
CALL(acct, 51, acct, 163);
CALL(umount2, 52, umount2, 166);
CALL(setpgid, 57, setpgid, 109);
CALL(umask, 60, umask, 95);
CALL(chroot, 61, chroot, 161);
CALL(dup2, 63, dup2, 33);
CALL(getppid, 64, getppid, 110);
CALL(getpgrp, 65, getpgrp, 111);
CALL(setsid, 66, setsid, 112);
CALL(sethostname, 74, sethostname, 170);
CALL(symlink, 83, symlink, 88);
CALL(readlink, 85, readlink, 89);
CALL(swapon, 87, swapon, 167);
CALL(reboot, 88, reboot, 169);
CALL(munmap, 91, munmap, 11);
CALL(fchmod, 94, fchmod, 91);
CALL(getpriority, 96, getpriority, 140);
CALL(setpriority, 97, setpriority, 141);
CALL(syslog, 103, syslog, 103);
CALL(vhangup, 111, vhangup, 153);
CALL(sigreturn, 119, rt_sigreturn, 15);
CALL(swapoff, 115, swapoff, 168);
CALL(fsync, 118, fsync, 74);
CALL(setdomainname, 121, setdomainname, 171);
CALL(uname, 122, uname, 63);
CALL(mprotect, 125, mprotect, 10);
CALL(getpgid, 132, getpgid, 121);
CALL(fchdir, 133, fchdir, 81);
CALL(personality, 136, personality, 135);
CALL(flock, 143, flock, 73);
CALL(msync, 144, msync, 26);
CALL(getsid, 147, getsid, 124);
CALL(fdatasync, 148, fdatasync, 75);
CALL(mlock, 150, mlock, 149);
CALL(munlock, 151, munlock, 150);
CALL(mlockall, 152, mlockall, 151);
CALL(munlockall, 153, munlockall, 152);
CALL(sched_setparam, 154, sched_setparam, 142);
CALL(sched_getparam, 155, sched_getparam, 143);
CALL(sched_setscheduler, 156, sched_setscheduler, 144);
CALL(sched_getscheduler, 157, sched_getscheduler, 145);
CALL(sched_yield, 158, sched_yield, 24);
CALL(sched_get_priority_max, 159, sched_get_priority_max, 146);
CALL(sched_get_priority_min, 160, sched_get_priority_min, 147);
CALL(mremap, 163, mremap, 25);
CALL(prctl, 172, prctl, 157);
CALL(rt_sigreturn, 173, rt_sigreturn, 15);
CALL(rt_sigprocmask, 175, rt_sigprocmask, 14);
CALL(rt_sigpending, 176, rt_sigpending, 127);
CALL(rt_sigsuspend, 179, rt_sigsuspend, 130);
CALL(getcwd, 183, getcwd, 79);
CALL(capget, 184, capget, 125);
CALL(capset, 185, capset, 126);
CALL(vfork, 190, vfork, 58);
CALL(lchown32, 198, lchown, 94);
CALL(getuid32, 199, getuid, 102);
CALL(getgid32, 200, getgid, 104);
CALL(geteuid32, 201, geteuid, 107);
CALL(getegid32, 202, getegid, 108);
CALL(setreuid32, 203, setreuid, 113);
CALL(setregid32, 204, setregid, 114);
CALL(getgroups32, 205, getgroups, 115);
CALL(setgroups32, 206, setgroups, 116);
CALL(fchown32, 207, fchown, 93);
CALL(setresuid32, 208, setresuid, 117);
CALL(getresuid32, 209, getresuid, 118);
CALL(setresgid32, 210, setresgid, 119);
CALL(getresgid32, 211, getresgid, 120);
CALL(chown32, 212, chown, 92);
CALL(setuid32, 213, setuid, 105);
CALL(setgid32, 214, setgid, 106);
CALL(setfsuid32, 215, setfsuid, 122);
CALL(setfsgid32, 216, setfsgid, 123);
CALL(pivot_root, 217, pivot_root, 155);
CALL(mincore, 218, mincore, 27);
CALL(madvise, 219, madvise, 28);
CALL(getdents64, 220, getdents64, 217);
CALL(gettid, 224, gettid, 186);
CALL(setxattr, 226, setxattr, 188);
CALL(lsetxattr, 227, lsetxattr, 189);
CALL(fsetxattr, 228, fsetxattr, 190);
CALL(getxattr, 229, getxattr, 191);
CALL(lgetxattr, 230, lgetxattr, 192);
CALL(fgetxattr, 231, fgetxattr, 193);
CALL(listxattr, 232, listxattr, 194);
CALL(llistxattr, 233, llistxattr, 195);
CALL(flistxattr, 234, flistxattr, 196);
CALL(removexattr, 235, removexattr, 197);
CALL(lremovexattr, 236, lremovexattr, 198);
CALL(fremovexattr, 237, fremovexattr, 199);
CALL(tkill, 238, tkill, 200);
CALL(sendfile64, 239, sendfile, 40);
CALL(sched_setaffinity, 241, sched_setaffinity, 203);
CALL(sched_getaffinity, 242, sched_getaffinity, 204);
CALL(exit_group, 252, exit_group, 231);
CALL(epoll_create, 254, epoll_create, 213);
CALL(epoll_ctl, 255, epoll_ctl, 233);
CALL(epoll_wait, 256, epoll_wait, 232);
CALL(remap_file_pages, 257, remap_file_pages, 216);
CALL(set_tid_address, 258, set_tid_address, 218);
CALL(tgkill, 270, tgkill, 234);
CALL(ioprio_set, 289, ioprio_set, 251);
CALL(ioprio_get, 290, ioprio_get, 252);
CALL(inotify_init, 291, inotify_init, 253);
CALL(inotify_add_watch, 292, inotify_add_watch, 254);
CALL(inotify_rm_watch, 293, inotify_rm_watch, 255);
CALL(openat, 295, openat, 257);
CALL(mkdirat, 296, mkdirat, 258);
CALL(mknodat, 297, mknodat, 259);
CALL(fchownat, 298, fchownat, 260);
CALL(unlinkat, 301, unlinkat, 263);
CALL(renameat, 302, renameat, 264);
CALL(linkat, 303, linkat, 265);
CALL(symlinkat, 304, symlinkat, 266);
CALL(readlinkat, 305, readlinkat, 267);
CALL(fchmodat, 306, fchmodat, 268);
CALL(faccessat, 307, faccessat, 269);
CALL(unshare, 310, unshare, 272);
CALL(set_robust_list, 311, set_robust_list, 273);
CALL(splice, 313, splice, 275);
CALL(tee, 315, tee, 276);
CALL(getcpu, 318, getcpu, 309);
CALL(epoll_pwait, 319, epoll_pwait, 281);
CALL(signalfd, 321, signalfd, 282);
CALL(timerfd_create, 322, timerfd_create, 283);
CALL(eventfd, 323, eventfd, 284);
CALL(signalfd4, 327, signalfd4, 289);
CALL(eventfd2, 328, eventfd2, 290);
CALL(epoll_create1, 329, epoll_create1, 291);
CALL(dup3, 330, dup3, 292);
CALL(pipe2, 331, pipe2, 293);
CALL(inotify_init1, 332, inotify_init1, 294);
CALL(perf_event_open, 336, perf_event_open, 298);
CALL(prlimit64, 340, prlimit64, 302);
CALL(syncfs, 344, syncfs, 306);
CALL(setns, 346, setns, 308);
CALL(renameat2, 353, renameat2, 316);
CALL(getrandom, 355, getrandom, 318);
CALL(memfd_create, 356, memfd_create, 319);
CALL(socket, 359, socket, 41);
CALL(socketpair, 360, socketpair, 53);
CALL(bind, 361, bind, 49);
CALL(connect, 362, connect, 42);
CALL(listen, 363, listen, 50);
CALL(accept4, 364, accept4, 288);
CALL(getsockname, 367, getsockname, 51);
CALL(getpeername, 368, getpeername, 52);
CALL(sendto, 369, sendto, 44);
CALL(recvfrom, 371, recvfrom, 45);
CALL(shutdown, 373, shutdown, 48);
CALL(userfaultfd, 374, userfaultfd, 323);
CALL(membarrier, 375, membarrier, 324);
CALL(mlock2, 376, mlock2, 325);
CALL(copy_file_range, 377, copy_file_range, 326);
CALL(pkey_mprotect, 380, pkey_mprotect, 329);
CALL(pkey_alloc, 381, pkey_alloc, 330);
CALL(pkey_free, 382, pkey_free, 331);
CALL(statx, 383, statx, 332);
CALL(rseq, 386, rseq, 334);
CALL(clock_gettime64, 403, clock_gettime, 228);
CALL(clock_getres_time64, 406, clock_getres, 229);
CALL(timerfd_gettime64, 410, timerfd_gettime, 287);
CALL(sched_rr_get_interval_time64, 423, sched_rr_get_interval, 148);
CALL(io_uring_setup, 425, io_uring_setup, 425);
CALL(io_uring_enter, 426, io_uring_enter, 426);
CALL(io_uring_register, 427, io_uring_register, 427);
CALL(open_tree, 428, open_tree, 428);
CALL(move_mount, 429, move_mount, 429);
CALL(fsopen, 430, fsopen, 430);
CALL(fsconfig, 431, fsconfig, 431);
CALL(fsmount, 432, fsmount, 432);
CALL(fspick, 433, fspick, 433);
CALL(pidfd_open, 434, pidfd_open, 434);
CALL(close_range, 436, close_range, 436);
CALL(openat2, 437, openat2, 437);
CALL(pidfd_getfd, 438, pidfd_getfd, 438);
CALL(faccessat2, 439, faccessat2, 439);
CALL(mount_setattr, 442, mount_setattr, 442);
CALL(landlock_create_ruleset, 444, landlock_create_ruleset, 444);
CALL(landlock_add_rule, 445, landlock_add_rule, 445);
CALL(landlock_restrict_self, 446, landlock_restrict_self, 446);
CALL(process_mrelease, 448, process_mrelease, 448);
CALL(set_mempolicy_home_node, 450, set_mempolicy_home_node, 450);
CALL(cachestat, 451, cachestat, 451);
CALL(fchmodat2, 452, fchmodat2, 452);

/* Calls whose arguments unixd converts, and the shared calls it makes for them. */
GUEST(NUMBER(waitpid, 7));
GUEST(NUMBER(execve, 11));
GUEST(NUMBER(time, 13));
GUEST(NUMBER(lchown, 16));
GUEST(NUMBER(lseek, 19));
GUEST(NUMBER(umount, 22));
GUEST(NUMBER(setuid, 23));
GUEST(NUMBER(getuid, 24));
GUEST(NUMBER(utime, 30));
GUEST(NUMBER(times, 43));
GUEST(NUMBER(setgid, 46));
GUEST(NUMBER(getgid, 47));
GUEST(NUMBER(geteuid, 49));
GUEST(NUMBER(getegid, 50));
GUEST(NUMBER(ioctl, 54));
GUEST(NUMBER(fcntl, 55));
GUEST(NUMBER(sigaction, 67));
GUEST(NUMBER(setreuid, 70));
GUEST(NUMBER(setregid, 71));
GUEST(NUMBER(sigsuspend, 72));
GUEST(NUMBER(sigpending, 73));
GUEST(NUMBER(setrlimit, 75));
GUEST(NUMBER(getrlimit, 76));
GUEST(NUMBER(getrusage, 77));
GUEST(NUMBER(gettimeofday, 78));
GUEST(NUMBER(getgroups, 80));
GUEST(NUMBER(setgroups, 81));
GUEST(NUMBER(select, 82));
GUEST(NUMBER(mmap, 90));
GUEST(NUMBER(truncate, 92));
GUEST(NUMBER(ftruncate, 93));
GUEST(NUMBER(fchown, 95));
GUEST(NUMBER(statfs, 99));
GUEST(NUMBER(fstatfs, 100));
GUEST(NUMBER(socketcall, 102));
GUEST(NUMBER(setitimer, 104));
GUEST(NUMBER(getitimer, 105));
GUEST(NUMBER(stat, 106));
GUEST(NUMBER(lstat, 107));
GUEST(NUMBER(fstat, 108));
GUEST(NUMBER(wait4, 114));
GUEST(NUMBER(sysinfo, 116));
GUEST(NUMBER(clone, 120));
GUEST(NUMBER(sigprocmask, 126));
GUEST(NUMBER(setfsuid, 138));
GUEST(NUMBER(setfsgid, 139));
GUEST(NUMBER(_llseek, 140));
GUEST(NUMBER(_newselect, 142));
GUEST(NUMBER(readv, 145));
GUEST(NUMBER(writev, 146));
GUEST(NUMBER(sched_rr_get_interval, 161));
GUEST(NUMBER(nanosleep, 162));
GUEST(NUMBER(setresuid, 164));
GUEST(NUMBER(getresuid, 165));
GUEST(NUMBER(poll, 168));
GUEST(NUMBER(setresgid, 170));
GUEST(NUMBER(getresgid, 171));
GUEST(NUMBER(rt_sigaction, 174));
GUEST(NUMBER(rt_sigtimedwait, 177));
GUEST(NUMBER(pread64, 180));
GUEST(NUMBER(pwrite64, 181));
GUEST(NUMBER(chown, 182));
GUEST(NUMBER(sigaltstack, 186));
GUEST(NUMBER(sendfile, 187));
GUEST(NUMBER(ugetrlimit, 191));
GUEST(NUMBER(mmap2, 192));
GUEST(NUMBER(truncate64, 193));
GUEST(NUMBER(ftruncate64, 194));
GUEST(NUMBER(stat64, 195));
GUEST(NUMBER(lstat64, 196));
GUEST(NUMBER(fstat64, 197));
GUEST(NUMBER(fcntl64, 221));
GUEST(NUMBER(readahead, 225));
GUEST(NUMBER(futex, 240));
GUEST(NUMBER(set_thread_area, 243));
GUEST(NUMBER(get_thread_area, 244));
GUEST(NUMBER(fadvise64, 250));
GUEST(NUMBER(clock_settime, 264));
GUEST(NUMBER(clock_gettime, 265));
GUEST(NUMBER(clock_getres, 266));
GUEST(NUMBER(clock_nanosleep, 267));
GUEST(NUMBER(statfs64, 268));
GUEST(NUMBER(fstatfs64, 269));
GUEST(NUMBER(utimes, 271));
GUEST(NUMBER(fadvise64_64, 272));
GUEST(NUMBER(waitid, 284));
GUEST(NUMBER(futimesat, 299));
GUEST(NUMBER(fstatat64, 300));
GUEST(NUMBER(pselect6, 308));
GUEST(NUMBER(ppoll, 309));
GUEST(NUMBER(sync_file_range, 314));
GUEST(NUMBER(utimensat, 320));
GUEST(NUMBER(fallocate, 324));
GUEST(NUMBER(timerfd_settime, 325));
GUEST(NUMBER(timerfd_gettime, 326));
GUEST(NUMBER(preadv, 333));
GUEST(NUMBER(pwritev, 334));
GUEST(NUMBER(recvmmsg, 337));
GUEST(NUMBER(sendmmsg, 345));
GUEST(NUMBER(getsockopt, 365));
GUEST(NUMBER(setsockopt, 366));
GUEST(NUMBER(sendmsg, 370));
GUEST(NUMBER(recvmsg, 372));
GUEST(NUMBER(preadv2, 378));
GUEST(NUMBER(pwritev2, 379));
GUEST(NUMBER(clock_settime64, 404));
GUEST(NUMBER(clock_nanosleep_time64, 407));
GUEST(NUMBER(timerfd_settime64, 411));
GUEST(NUMBER(utimensat_time64, 412));
GUEST(NUMBER(pselect6_time64, 413));
GUEST(NUMBER(ppoll_time64, 414));
GUEST(NUMBER(recvmmsg_time64, 417));
GUEST(NUMBER(rt_sigtimedwait_time64, 421));
GUEST(NUMBER(futex_time64, 422));
GUEST(NUMBER(epoll_pwait2, 441));
SHARED(NUMBER(stat, 4));
SHARED(NUMBER(fstat, 5));
SHARED(NUMBER(lstat, 6));
SHARED(NUMBER(poll, 7));
SHARED(NUMBER(lseek, 8));
SHARED(NUMBER(mmap, 9));
SHARED(NUMBER(rt_sigaction, 13));
SHARED(NUMBER(rt_sigprocmask, 14));
SHARED(NUMBER(rt_sigreturn, 15));
SHARED(NUMBER(ioctl, 16));
SHARED(NUMBER(pread64, 17));
SHARED(NUMBER(pwrite64, 18));
SHARED(NUMBER(readv, 19));
SHARED(NUMBER(writev, 20));
SHARED(NUMBER(select, 23));
SHARED(NUMBER(nanosleep, 35));
SHARED(NUMBER(getitimer, 36));
SHARED(NUMBER(setitimer, 38));
SHARED(NUMBER(sendfile, 40));
SHARED(NUMBER(sendmsg, 46));
SHARED(NUMBER(recvmsg, 47));
SHARED(NUMBER(setsockopt, 54));
SHARED(NUMBER(getsockopt, 55));
SHARED(NUMBER(clone, 56));
SHARED(NUMBER(execve, 59));
SHARED(NUMBER(wait4, 61));
SHARED(NUMBER(fcntl, 72));
SHARED(NUMBER(truncate, 76));
SHARED(NUMBER(ftruncate, 77));
SHARED(NUMBER(chown, 92));
SHARED(NUMBER(fchown, 93));
SHARED(NUMBER(lchown, 94));
SHARED(NUMBER(gettimeofday, 96));
SHARED(NUMBER(getrlimit, 97));
SHARED(NUMBER(getrusage, 98));
SHARED(NUMBER(sysinfo, 99));
SHARED(NUMBER(times, 100));
SHARED(NUMBER(getuid, 102));
SHARED(NUMBER(getgid, 104));
SHARED(NUMBER(setuid, 105));
SHARED(NUMBER(setgid, 106));
SHARED(NUMBER(geteuid, 107));
SHARED(NUMBER(getegid, 108));
SHARED(NUMBER(setreuid, 113));
SHARED(NUMBER(setregid, 114));
SHARED(NUMBER(getgroups, 115));
SHARED(NUMBER(setgroups, 116));
SHARED(NUMBER(setresuid, 117));
SHARED(NUMBER(getresuid, 118));
SHARED(NUMBER(setresgid, 119));
SHARED(NUMBER(getresgid, 120));
SHARED(NUMBER(setfsuid, 122));
SHARED(NUMBER(setfsgid, 123));
SHARED(NUMBER(rt_sigpending, 127));
SHARED(NUMBER(rt_sigtimedwait, 128));
SHARED(NUMBER(rt_sigsuspend, 130));
SHARED(NUMBER(sigaltstack, 131));
SHARED(NUMBER(statfs, 137));
SHARED(NUMBER(fstatfs, 138));
SHARED(NUMBER(sched_rr_get_interval, 148));
SHARED(NUMBER(setrlimit, 160));
SHARED(NUMBER(umount2, 166));
SHARED(NUMBER(readahead, 187));
SHARED(NUMBER(time, 201));
SHARED(NUMBER(futex, 202));
SHARED(NUMBER(fadvise64, 221));
SHARED(NUMBER(clock_settime, 227));
SHARED(NUMBER(clock_gettime, 228));
SHARED(NUMBER(clock_getres, 229));
SHARED(NUMBER(clock_nanosleep, 230));
SHARED(NUMBER(utimes, 235));
SHARED(NUMBER(waitid, 247));
SHARED(NUMBER(futimesat, 261));
SHARED(NUMBER(newfstatat, 262));
SHARED(NUMBER(pselect6, 270));
SHARED(NUMBER(ppoll, 271));
SHARED(NUMBER(sync_file_range, 277));
SHARED(NUMBER(utimensat, 280));
SHARED(NUMBER(fallocate, 285));
SHARED(NUMBER(timerfd_settime, 286));
SHARED(NUMBER(timerfd_gettime, 287));
SHARED(NUMBER(accept4, 288));
SHARED(NUMBER(preadv, 295));
SHARED(NUMBER(pwritev, 296));
SHARED(NUMBER(recvmmsg, 299));
SHARED(NUMBER(sendmmsg, 307));
SHARED(NUMBER(preadv2, 327));
SHARED(NUMBER(pwritev2, 328));
SHARED(NUMBER(epoll_pwait2, 441));
#endif
