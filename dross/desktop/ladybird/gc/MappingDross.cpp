#include "native.h"
#include <AK/Checked.h>
#include <AK/ScopeGuard.h>
#include <LibCore/System.h>
#include <dross/native_vm.h>
#include <sys/mman.h>

namespace Core::System {
ErrorOr<void*> mmap(void* address, size_t size, int protection, int flags,
    int fd, off_t offset, size_t alignment, StringView)
{
    if (!size || offset < 0 || (offset % PAGE_SIZE) || alignment > PAGE_SIZE)
        return Error::from_errno(EINVAL);
    if (flags & ~(MAP_PRIVATE | MAP_SHARED | MAP_ANONYMOUS))
        return Error::from_errno(ENOTSUP);
    if ((flags & MAP_PRIVATE) && (flags & MAP_SHARED))
        return Error::from_errno(EINVAL);
    if (protection & ~(PROT_READ | PROT_WRITE))
        return Error::from_errno(ENOTSUP);
    bool anonymous = flags & MAP_ANONYMOUS;
    // The delegated filesystem exposes reads and writes, not a disk pager.
    // Immutable resources use snapshots; private writes never write back to disk.
    if (!anonymous && (flags & MAP_SHARED) && (protection & PROT_WRITE))
        return Error::from_errno(ENOTSUP);
    Checked<size_t> rounded = size;
    rounded += PAGE_SIZE - 1;
    if (rounded.has_overflow())
        return Error::from_errno(EOVERFLOW);
    auto length = rounded.value() & ~(PAGE_SIZE - 1);
    auto* region = dross_vm_reserve(address, length);
    if (!region)
        return Error::from_errno(errno);
    ArmedScopeGuard release_on_error = [&] { dross_vm_release(region, length); };
    if (protection != PROT_NONE || !anonymous) {
        if (dross_vm_commit(region, length, DROSS_VM_READ | DROSS_VM_WRITE))
            return Error::from_errno(errno);
        if (!anonymous) {
            size_t read = 0;
            while (read < size) {
                auto count = ladybird_dross_file_pread(
                    fd, static_cast<u8*>(region) + read, size - read,
                    static_cast<u64>(offset) + read);
                if (count < 0)
                    return Error::from_errno(-count);
                if (count == 0)
                    return Error::from_string_literal(
                        "File was truncated while creating a resource snapshot");
                read += count;
            }
        }
        auto native_protection = ((protection & PROT_READ) ? DROSS_VM_READ : 0) | ((protection & PROT_WRITE) ? DROSS_VM_WRITE : 0);
        if (dross_vm_protect(region, length, native_protection))
            return Error::from_errno(errno);
    }
    release_on_error.disarm();
    return region;
}
ErrorOr<void> munmap(void* address, size_t size)
{
    Checked<size_t> length = size;
    length += PAGE_SIZE - 1;
    if (length.has_overflow())
        return Error::from_errno(EOVERFLOW);
    return release_address_space(address, length.value() & ~(PAGE_SIZE - 1));
}
} // namespace Core::System
