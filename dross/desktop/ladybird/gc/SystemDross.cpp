#include <LibCore/System.h>
#include <dross/native_vm.h>
#include <signal.h>
extern "C" int ladybird_child_terminate(uint64_t, int) __attribute__((weak));
extern "C" int ladybird_child_poll(uint64_t, int64_t*) __attribute__((weak));
namespace Core::System {
ErrorOr<void> kill(pid_t pid, int signal)
{
    // Only an owned child token denotes process authority. Unix process groups
    // and ambient numeric process identities are not capability lookups.
    if (pid >= -1)
        return Error::from_errno(ESRCH);
    auto token = static_cast<u64>(-static_cast<i64>(pid));
    if (signal == 0) {
        if (!ladybird_child_poll)
            return Error::from_errno(ESRCH);
        i64 status;
        auto result = ladybird_child_poll(token, &status);
        if (result < 0)
            return Error::from_errno(-result);
        return result == 0 ? ErrorOr<void> {} : ErrorOr<void> { Error::from_errno(ESRCH) };
    }
    if (signal != SIGTERM && signal != SIGKILL)
        return Error::from_errno(ENOTSUP);
    if (!ladybird_child_terminate)
        return Error::from_errno(ESRCH);
    auto result = ladybird_child_terminate(token, 128 + signal);
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
ErrorOr<void*> reserve_address_space(size_t size, MemoryTag)
{
    auto* result = dross_vm_reserve(nullptr, size);
    if (!result)
        return Error::from_errno(errno);
    return result;
}
ErrorOr<void> commit_memory(void* address, size_t size, MemoryTag)
{
    if (dross_vm_commit(address, size, DROSS_VM_READ | DROSS_VM_WRITE))
        return Error::from_errno(errno);
    return {};
}
ErrorOr<void*> allocate_anonymous_memory(size_t size, MemoryTag tag)
{
    auto* result = TRY(reserve_address_space(size, tag));
    auto committed = commit_memory(result, size, tag);
    if (committed.is_error()) {
        (void)dross_vm_release(result, size);
        return committed.release_error();
    }
    return result;
}
ErrorOr<void> protect_memory_readonly(void* address, size_t size)
{
    if (dross_vm_protect(address, size, DROSS_VM_READ))
        return Error::from_errno(errno);
    return {};
}
ErrorOr<void> decommit_memory(void* address, size_t size, MemoryTag)
{
    if (dross_vm_decommit(address, size))
        return Error::from_errno(errno);
    return {};
}
ErrorOr<void> release_address_space(void* address, size_t size)
{
    if (dross_vm_release(address, size))
        return Error::from_errno(errno);
    return {};
}
} // namespace Core::System
#include <unistd.h>
extern "C" {
struct NativeFileStat {
    uint64_t inode, size, modified, accessed;
    uint32_t mode;
};
int ladybird_dross_file_open(int, unsigned char const*, size_t, unsigned,
    unsigned);
int ladybird_dross_file_close(int);
int ladybird_dross_file_dup(int);
ssize_t ladybird_dross_file_read(int, unsigned char*, size_t);
ssize_t ladybird_dross_file_write(int, unsigned char const*, size_t);
int64_t ladybird_dross_file_seek(int, int64_t, int);
int ladybird_dross_file_stat(int, NativeFileStat*);
int ladybird_dross_path_stat(int, unsigned char const*, size_t, int,
    NativeFileStat*);
int ladybird_dross_file_op(int, unsigned, uint64_t);
int ladybird_dross_path_op(unsigned, unsigned char const*, size_t,
    unsigned char const*, size_t);
int ladybird_dross_directory_create(unsigned char const*, size_t, unsigned);
}
namespace Core::System {
static ErrorOr<void> result(int status)
{
    if (status < 0)
        return Error::from_errno(-status);
    return {};
}
static struct stat convert_stat(NativeFileStat const& info)
{
    struct stat out {};
    out.st_ino = info.inode;
    out.st_dev = 1;
    out.st_mode = info.mode;
    out.st_size = info.size;
    out.st_blksize = 4096;
    out.st_mtim.tv_sec = info.modified / 1000000000;
    out.st_mtim.tv_nsec = info.modified % 1000000000;
    out.st_atim.tv_sec = info.accessed / 1000000000;
    out.st_atim.tv_nsec = info.accessed % 1000000000;
    return out;
}
ErrorOr<int> openat(int base, StringView name, int flags, mode_t mode)
{
    // Native Directory.open checks and opens without following any symlink in
    // the single-threaded filesystem service. O_NOFOLLOW is already guaranteed.
    // O_PATH is not accepted as an ordinary readable file description.
    auto known = O_ACCMODE | O_CREAT | O_EXCL | O_TRUNC | O_APPEND | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW | O_DIRECTORY;
    if (flags & ~known)
        return Error::from_errno(ENOTSUP);
    unsigned native = 0;
    switch (flags & O_ACCMODE) {
    case O_RDONLY:
        native = 1;
        break;
    case O_WRONLY:
        native = 2;
        break;
    case O_RDWR:
        native = 3;
        break;
    default:
        return Error::from_errno(EINVAL);
    }
    if (flags & O_CREAT)
        native |= 4;
    if (flags & O_TRUNC)
        native |= 8;
    if (flags & O_EXCL)
        native |= 16;
    if (flags & O_DIRECTORY)
        native |= 1 << 8;
    if (flags & O_APPEND)
        native |= 1 << 9;
    auto fd = ladybird_dross_file_open(base,
        reinterpret_cast<unsigned char const*>(
            name.characters_without_null_termination()),
        name.length(), native, mode);
    if (fd < 0)
        return Error::from_errno(-fd);
    return fd;
}
ErrorOr<int> open(StringView name, int flags, mode_t mode)
{
    return openat(AT_FDCWD, name, flags, mode);
}
ErrorOr<void> close(int fd) { return result(ladybird_dross_file_close(fd)); }
ErrorOr<int> dup(int fd)
{
    auto copy = ladybird_dross_file_dup(fd);
    if (copy < 0)
        return Error::from_errno(-copy);
    return copy;
}
ErrorOr<size_t> read(int fd, Bytes bytes)
{
    auto count = ladybird_dross_file_read(fd, bytes.data(), bytes.size());
    if (count < 0)
        return Error::from_errno(-count);
    return static_cast<size_t>(count);
}
ErrorOr<size_t> write(int fd, ReadonlyBytes bytes)
{
    auto count = ladybird_dross_file_write(fd, bytes.data(), bytes.size());
    if (count < 0)
        return Error::from_errno(-count);
    return static_cast<size_t>(count);
}
ErrorOr<off_t> lseek(int fd, off_t offset, int whence)
{
    auto position = ladybird_dross_file_seek(fd, offset, whence);
    if (position < 0)
        return Error::from_errno(-position);
    return static_cast<off_t>(position);
}
ErrorOr<struct stat> fstat(int fd)
{
    NativeFileStat info {};
    TRY(result(ladybird_dross_file_stat(fd, &info)));
    if (info.size > static_cast<uint64_t>(NumericLimits<off_t>::max()))
        return Error::from_errno(EOVERFLOW);
    return convert_stat(info);
}
ErrorOr<struct stat> fstatat(int fd, StringView path, int flags)
{
    if (flags & ~AT_SYMLINK_NOFOLLOW)
        return Error::from_errno(ENOTSUP);
    NativeFileStat info {};
    TRY(result(ladybird_dross_path_stat(
        fd,
        reinterpret_cast<unsigned char const*>(
            path.characters_without_null_termination()),
        path.length(), flags & AT_SYMLINK_NOFOLLOW, &info)));
    if (info.size > static_cast<uint64_t>(NumericLimits<off_t>::max()))
        return Error::from_errno(EOVERFLOW);
    return convert_stat(info);
}
ErrorOr<struct stat> stat(StringView path)
{
    return fstatat(AT_FDCWD, path, 0);
}
ErrorOr<struct stat> lstat(StringView path)
{
    return fstatat(AT_FDCWD, path, AT_SYMLINK_NOFOLLOW);
}
ErrorOr<void> ftruncate(int fd, off_t length)
{
    if (length < 0)
        return Error::from_errno(EINVAL);
    return result(ladybird_dross_file_op(fd, 1, length));
}
ErrorOr<void> fchmod(int fd, mode_t mode)
{
    return result(ladybird_dross_file_op(fd, 2, mode));
}
ErrorOr<void> chmod(StringView path, mode_t mode)
{
    auto fd = TRY(open(path, O_WRONLY));
    auto changed = fchmod(fd, mode);
    auto closed = close(fd);
    if (changed.is_error())
        return changed.release_error();
    return closed;
}
ErrorOr<void> set_socket_blocking(int fd, bool)
{
    auto status = TRY(fstat(fd));
    if (S_ISREG(status.st_mode) || S_ISDIR(status.st_mode))
        return {};
    return Error::from_errno(ENOTSUP);
}
static ErrorOr<void> path_op(unsigned operation, StringView name,
    StringView to = {})
{
    return result(
        ladybird_dross_path_op(operation,
            reinterpret_cast<unsigned char const*>(
                name.characters_without_null_termination()),
            name.length(),
            reinterpret_cast<unsigned char const*>(
                to.characters_without_null_termination()),
            to.length()));
}
ErrorOr<void> mkdir(StringView path, mode_t mode)
{
    return result(ladybird_dross_directory_create(
        reinterpret_cast<unsigned char const*>(path.characters_without_null_termination()), path.length(), mode));
}
ErrorOr<void> unlink(StringView path) { return path_op(1, path); }
ErrorOr<void> rmdir(StringView path) { return path_op(2, path); }
ErrorOr<void> rename(StringView from, StringView to)
{
    return path_op(3, from, to);
}
pid_t getpid() { return ::getpid(); }
unsigned hardware_concurrency()
{
    auto count = ::sysconf(_SC_NPROCESSORS_ONLN);
    return count < 1 ? 1 : static_cast<unsigned>(count);
}
u64 physical_memory_bytes()
{
    auto pages = ::sysconf(_SC_PHYS_PAGES);
    return pages < 0 ? 0 : static_cast<u64>(pages) * PAGE_SIZE;
}
} // namespace Core::System
