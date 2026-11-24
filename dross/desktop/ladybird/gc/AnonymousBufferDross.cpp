// Native Memory capabilities have immutable size. These handles belong to the
// kernel capability table, never Core::File's process-local descriptor
// registry.
#include "native.h"
#include <LibCore/AnonymousBuffer.h>

namespace Core {
ErrorOr<AnonymousBuffer> AnonymousBuffer::create_with_size(size_t size)
{
    auto handle = ladybird_dross_memory_create(size);
    if (handle < 0)
        return Error::from_errno(-handle);
    return create_from_anon_fd(static_cast<int>(static_cast<uint32_t>(handle)),
        size);
}
ErrorOr<AnonymousBuffer> AnonymousBuffer::create_from_anon_fd(int fd,
    size_t size)
{
    return AnonymousBuffer(TRY(AnonymousBufferImpl::create(fd, size)));
}
ErrorOr<AnonymousBuffer> AnonymousBuffer::snapshot() const
{
    return snapshot(0, size());
}
ErrorOr<AnonymousBuffer> AnonymousBuffer::snapshot(size_t offset,
    size_t count) const
{
    if (!is_valid())
        return Error::from_string_literal(
            "Cannot snapshot an invalid anonymous buffer");
    if (offset > size() || count > size() - offset)
        return Error::from_string_literal(
            "Anonymous buffer snapshot range is out of bounds");
    TRY(validate_backing_size());
    auto copy = TRY(create_with_size(count));
    if (count)
        bytes().slice(offset, count).copy_to({ copy.data<u8>(), count });
    return copy;
}
ErrorOr<void> AnonymousBuffer::validate_backing_size() const
{
    if (!is_valid())
        return Error::from_string_literal(
            "Cannot validate the backing store of an invalid anonymous buffer");
    auto backing_size = ladybird_dross_memory_size(static_cast<uint32_t>(fd()));
    if (backing_size < 0)
        return Error::from_errno(-backing_size);
    if (static_cast<u64>(backing_size) < size())
        return Error::from_string_literal(
            "Anonymous buffer is smaller than its claimed size");
    return {};
}
void AnonymousBuffer::populate_for_reading() const
{
    // Prefaulting is optional advice. Native mappings fault in their Memory
    // object's backing pages on demand without changing sharing semantics.
}
ErrorOr<NonnullRefPtr<AnonymousBufferImpl>>
AnonymousBufferImpl::create(int fd, size_t size)
{
    auto close_on_error =
        [&](Error error) -> ErrorOr<NonnullRefPtr<AnonymousBufferImpl>> {
        ladybird_dross_handle_close(static_cast<uint32_t>(fd));
        return error;
    };
    auto backing_size = ladybird_dross_memory_size(static_cast<uint32_t>(fd));
    if (backing_size < 0)
        return close_on_error(Error::from_errno(-backing_size));
    if (static_cast<u64>(backing_size) < size)
        return close_on_error(Error::from_string_literal(
            "Anonymous buffer is smaller than its claimed size"));
    void* data = nullptr;
    if (size) {
        auto mapped = ladybird_dross_memory_map(static_cast<uint32_t>(fd), size);
        if (mapped < 0)
            return close_on_error(Error::from_errno(-mapped));
        data = reinterpret_cast<void*>(mapped);
    }
    auto impl = AK::adopt_nonnull_ref_or_enomem(
        new (nothrow) AnonymousBufferImpl(fd, size, data));
    if (impl.is_error()) {
        if (data)
            ladybird_dross_memory_unmap(data, size);
        return close_on_error(impl.release_error());
    }
    return impl.release_value();
}
AnonymousBufferImpl::AnonymousBufferImpl(int fd, size_t size, void* data)
    : m_fd(fd)
    , m_size(size)
    , m_data(data)
{
}
AnonymousBufferImpl::~AnonymousBufferImpl()
{
    if (m_data)
        VERIFY(ladybird_dross_memory_unmap(m_data, m_size) == 0);
    if (m_fd != -1)
        VERIFY(ladybird_dross_handle_close(static_cast<uint32_t>(m_fd)) == 0);
}
} // namespace Core
