// SPDX-License-Identifier: BSD-2-Clause
#include <RequestServer/Native.h>
#include <RequestServer/RequestPipe.h>
namespace RequestServer {
RequestPipe::RequestPipe(int reader, int writer)
    : m_reader_fd(reader)
    , m_writer_fd(writer)
{
    VERIFY(reader != -1 && writer != -1);
}
RequestPipe::RequestPipe(RequestPipe&& other)
    : m_reader_fd(exchange(other.m_reader_fd, -1))
    , m_writer_fd(exchange(other.m_writer_fd, -1))
{
}
RequestPipe& RequestPipe::operator=(RequestPipe&& other)
{
    if (this != &other) {
        if (m_reader_fd != -1)
            MUST(native_close(m_reader_fd));
        if (m_writer_fd != -1)
            MUST(native_close(m_writer_fd));
        m_reader_fd = exchange(other.m_reader_fd, -1);
        m_writer_fd = exchange(other.m_writer_fd, -1);
    }
    return *this;
}
RequestPipe::~RequestPipe()
{
    if (m_reader_fd != -1)
        MUST(native_close(m_reader_fd));
    if (m_writer_fd != -1)
        MUST(native_close(m_writer_fd));
}
ErrorOr<RequestPipe> RequestPipe::create()
{
    int pair[2];
    TRY(native_channel_pair(pair));
    return RequestPipe(pair[0], pair[1]);
}
ErrorOr<size_t> RequestPipe::write(ReadonlyBytes bytes)
{
    return native_send(m_writer_fd, bytes, 0);
}
} // namespace RequestServer
