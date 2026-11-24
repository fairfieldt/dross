#include <LibCore/File.h>
#include <LibCore/native.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/File.h>

namespace IPC {
File File::adopt_file(NonnullOwnPtr<Core::File> file)
{
    auto raw = ladybird_dross_file_export(file->fd());
    VERIFY(raw >= 0);
    return File(static_cast<int>(static_cast<uint32_t>(raw)));
}
File File::adopt_fd(int fd) { return File(fd); }
ErrorOr<File> File::clone_fd(int fd)
{
    auto raw = ladybird_dross_handle_duplicate(static_cast<uint32_t>(fd));
    if (raw < 0)
        return Error::from_errno(-raw);
    return File(static_cast<int>(static_cast<uint32_t>(raw)));
}
File::File(int fd) : m_fd(fd) { }
File::File(File&& other) : m_fd(exchange(other.m_fd, -1)) { }
File& File::operator=(File&& other)
{
    if (this != &other) {
        if (m_fd != -1) ladybird_dross_handle_close(static_cast<uint32_t>(m_fd));
        m_fd = exchange(other.m_fd, -1);
    }
    return *this;
}
File::~File() { if (m_fd != -1) ladybird_dross_handle_close(static_cast<uint32_t>(m_fd)); }
template<> ErrorOr<File> decode(Decoder& decoder)
{
    auto attachment = TRY(decoder.attachments().try_dequeue());
    auto raw = attachment.to_fd();
    if (raw == -1)
        return Error::from_string_literal("Missing native capability attachment");
    return File::adopt_fd(raw);
}
}
