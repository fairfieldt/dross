#include "native.h"
#include <AK/Checked.h>
#include <AK/ScopeGuard.h>
#include <LibCore/MappedFile.h>
#include <LibCore/System.h>

namespace Core {
ErrorOr<NonnullOwnPtr<MappedFile>>
MappedFile::map_from_native_handle_and_close(int raw, StringView path,
    Mode mode)
{
    auto size = ladybird_dross_memory_size(static_cast<uint32_t>(raw));
    if (size < 0) {
        auto id = ladybird_dross_file_import(static_cast<uint32_t>(raw), 1);
        if (id < 0)
            return Error::from_errno(-id);
        return map_from_fd_and_close(id, path, mode);
    }
    return map_from_native_handle_range_and_close(raw, path, 0, size, mode);
}
ErrorOr<NonnullOwnPtr<MappedFile>>
MappedFile::map_from_native_handle_range_and_close(int raw, StringView path,
    off_t offset, size_t size,
    Mode mode)
{
    auto native_size = ladybird_dross_memory_size(static_cast<uint32_t>(raw));
    if (native_size < 0) {
        auto id = ladybird_dross_file_import(static_cast<uint32_t>(raw), 1);
        if (id < 0)
            return Error::from_errno(-id);
        return map_from_fd_range_and_close(id, path, offset, size, mode);
    }
    ScopeGuard close = [&] {
        ladybird_dross_handle_close(static_cast<uint32_t>(raw));
    };
    if (offset < 0 || static_cast<u64>(offset) > static_cast<u64>(native_size) || size > static_cast<u64>(native_size) - offset)
        return Error::from_errno(EINVAL);
    if (!size)
        return adopt_own(*new MappedFile(nullptr, 0, nullptr, 0, mode));
    auto aligned_offset = align_down_to(static_cast<size_t>(offset), PAGE_SIZE);
    auto delta = offset - aligned_offset;
    Checked<size_t> range = size;
    range += delta;
    range += PAGE_SIZE - 1;
    if (range.has_overflow())
        return Error::from_errno(EOVERFLOW);
    auto length = range.value() & ~(PAGE_SIZE - 1);
    auto mapped = ladybird_dross_memory_map_readonly(static_cast<uint32_t>(raw),
        aligned_offset, length);
    if (mapped < 0)
        return Error::from_errno(-mapped);
    auto* original = reinterpret_cast<void*>(mapped);
    ScopeGuard unmap = [&] { ladybird_dross_memory_unmap(original, length); };
    auto* copy = TRY(System::allocate_anonymous_memory(length));
    ArmedScopeGuard free_copy = [&] {
        (void)System::release_address_space(copy, length);
    };
    __builtin_memcpy(copy, static_cast<u8*>(original) + delta, size);
    if (mode == Mode::ReadOnly)
        TRY(System::protect_memory_readonly(copy, length));
    free_copy.disarm();
    return adopt_own(*new MappedFile(copy, length, copy, size, mode));
}
} // namespace Core
