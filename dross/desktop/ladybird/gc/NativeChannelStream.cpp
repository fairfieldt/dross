#include "NativeChannelStream.h"
#include "native.h"
#include <AK/ByteBuffer.h>
namespace Core {
ErrorOr<size_t> NativeChannelStream::transfer_file(int file_id,
    int channel_handle,
    size_t offset,
    size_t length)
{
    if (!length)
        return 0;
    auto bytes = TRY(ByteBuffer::create_uninitialized(min(length, 64 * KiB)));
    auto count = ladybird_dross_file_pread(file_id, bytes.data(), bytes.size(), offset);
    if (count < 0)
        return Error::from_errno(-count);
    if (!count)
        return Error::from_errno(EIO);
    auto sent = ladybird_dross_stream_write(static_cast<u32>(channel_handle),
        bytes.data(), count);
    if (sent < 0)
        return Error::from_errno(-sent);
    return static_cast<size_t>(sent);
}
ErrorOr<Bytes> NativeChannelStream::read_some(Bytes bytes)
{
    if (!is_open())
        return Error::from_errno(EBADF);
    if (bytes.is_empty() || m_eof)
        return bytes.trim(0);
    auto count = ladybird_dross_stream_read(static_cast<uint32_t>(m_handle),
        bytes.data(), bytes.size());
    if (count == -EPIPE) {
        m_eof = true;
        return bytes.trim(0);
    }
    if (count < 0)
        return Error::from_errno(-count);
    return bytes.trim(count);
}
ErrorOr<size_t> NativeChannelStream::write_some(ReadonlyBytes bytes)
{
    if (!is_open())
        return Error::from_errno(EBADF);
    auto count = ladybird_dross_stream_write(static_cast<uint32_t>(m_handle),
        bytes.data(), bytes.size());
    if (count < 0)
        return Error::from_errno(-count);
    return count;
}
void NativeChannelStream::close()
{
    if (m_handle != -1)
        ladybird_dross_handle_close(static_cast<uint32_t>(exchange(m_handle, -1)));
}
} // namespace Core
