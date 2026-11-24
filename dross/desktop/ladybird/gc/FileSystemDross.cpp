#include <AK/Array.h>
#include <AK/Checked.h>
#include <AK/Time.h>
#include <LibCore/System.h>

extern "C" {
intptr_t ladybird_dross_readlink(unsigned char const*, size_t, unsigned char*,
    size_t);
int ladybird_dross_symlink(unsigned char const*, size_t, unsigned char const*,
    size_t);
int ladybird_dross_path_op(unsigned, unsigned char const*, size_t,
    unsigned char const*, size_t);
int ladybird_dross_path_times(int, unsigned char const*, size_t, unsigned,
    uint64_t, uint64_t);
}

namespace Core::System {
ErrorOr<ByteString> getcwd()
{
    // Relative paths are always relative to the process's delegated root.
    return ByteString("/");
}
ErrorOr<ByteString> readlink(StringView name)
{
    Array<u8, 4096> bytes;
    auto length = ladybird_dross_readlink(
        reinterpret_cast<u8 const*>(name.characters_without_null_termination()),
        name.length(), bytes.data(), bytes.size());
    if (length < 0)
        return Error::from_errno(-length);
    return ByteString(reinterpret_cast<char const*>(bytes.data()), length);
}
ErrorOr<void> link(StringView from, StringView to)
{
    auto result = ladybird_dross_path_op(
        4,
        reinterpret_cast<u8 const*>(from.characters_without_null_termination()),
        from.length(),
        reinterpret_cast<u8 const*>(to.characters_without_null_termination()),
        to.length());
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
ErrorOr<void> symlink(StringView target, StringView name)
{
    auto result = ladybird_dross_symlink(
        reinterpret_cast<u8 const*>(
            target.characters_without_null_termination()),
        target.length(),
        reinterpret_cast<u8 const*>(name.characters_without_null_termination()),
        name.length());
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
ErrorOr<void> fchown(int fd, uid_t, gid_t)
{
    TRY(fstat(fd));
    // Ownership changes are not part of the delegated File protocol.
    return Error::from_errno(ENOTSUP);
}
ErrorOr<void> utimensat(int fd, StringView name, timespec const times[2],
    int flags)
{
    if (flags & ~AT_SYMLINK_NOFOLLOW)
        return Error::from_errno(EINVAL);
    if (flags & AT_SYMLINK_NOFOLLOW)
        return Error::from_errno(ENOTSUP);
    unsigned native_flags = 0;
    u64 values[2] {};
    auto now = UnixDateTime::now().nanoseconds_since_epoch();
    for (size_t i = 0; i < 2; ++i) {
        if (times && times[i].tv_nsec == UTIME_OMIT)
            continue;
        native_flags |= 1u << i;
        if (!times || times[i].tv_nsec == UTIME_NOW) {
            if (now < 0)
                return Error::from_errno(EOVERFLOW);
            values[i] = now;
        } else {
            if (times[i].tv_sec < 0 || times[i].tv_nsec < 0 || times[i].tv_nsec >= 1000000000)
                return Error::from_errno(EINVAL);
            Checked<u64> nanoseconds = times[i].tv_sec;
            nanoseconds *= 1000000000;
            nanoseconds += times[i].tv_nsec;
            if (nanoseconds.has_overflow())
                return Error::from_errno(EOVERFLOW);
            values[i] = nanoseconds.value();
        }
    }
    auto result = ladybird_dross_path_times(
        fd,
        reinterpret_cast<u8 const*>(name.characters_without_null_termination()),
        name.length(), native_flags, values[0], values[1]);
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
} // namespace Core::System
