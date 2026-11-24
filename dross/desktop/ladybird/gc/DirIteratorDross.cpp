#include "native.h"
#include <LibCore/DirIterator.h>
#include <LibCore/System.h>

namespace Core {
DirIterator::DirIterator(ByteString path, Flags flags)
    : m_path(move(path))
    , m_flags(flags)
{
    auto file = System::open(m_path, O_RDONLY | O_DIRECTORY);
    if (file.is_error()) {
        m_error = file.release_error();
        return;
    }
    m_native_fd = file.release_value();
    auto result = ladybird_dross_directory_open(m_native_fd);
    if (result < 0) {
        m_error = Error::from_errno(-result);
        return;
    }
    m_dir = reinterpret_cast<DIR*>(result);
}
DirIterator::~DirIterator()
{
    if (m_dir)
        ladybird_dross_directory_close(m_dir);
    if (m_native_fd != -1)
        (void)System::close(m_native_fd);
}
DirIterator::DirIterator(DirIterator&& other)
    : m_dir(exchange(other.m_dir, nullptr))
    , m_native_fd(exchange(other.m_native_fd, -1))
    , m_error(move(other.m_error))
    , m_next(move(other.m_next))
    , m_path(move(other.m_path))
    , m_flags(other.m_flags)
{
}
DirectoryEntry::Type
DirectoryEntry::directory_entry_type_from_stat(mode_t mode)
{
    switch (mode & S_IFMT) {
    case S_IFREG:
        return Type::File;
    case S_IFDIR:
        return Type::Directory;
    case S_IFLNK:
        return Type::SymbolicLink;
    case S_IFCHR:
        return Type::CharacterDevice;
    case S_IFBLK:
        return Type::BlockDevice;
    case S_IFIFO:
        return Type::NamedPipe;
    case S_IFSOCK:
        return Type::Socket;
    default:
        return Type::Unknown;
    }
}
bool DirIterator::advance_next()
{
    if (!m_dir || m_error.has_value())
        return false;
    while (true) {
        unsigned char const* name;
        uint32_t mode;
        uint64_t inode;
        auto result = ladybird_dross_directory_next(m_dir, &name, &mode, &inode);
        if (result <= 0) {
            if (result < 0)
                m_error = Error::from_errno(-result);
            return false;
        }
        ByteString entry_name(reinterpret_cast<char const*>(name));
        if ((m_flags & SkipDots) && entry_name.starts_with('.'))
            continue;
        if ((m_flags & SkipParentAndBaseDir) && (entry_name == "." || entry_name == ".."))
            continue;
        m_next = DirectoryEntry { DirectoryEntry::directory_entry_type_from_stat(mode),
            move(entry_name), inode };
        return true;
    }
}
bool DirIterator::has_next() { return m_next.has_value() || advance_next(); }
Optional<DirectoryEntry> DirIterator::next()
{
    if (!m_next.has_value())
        advance_next();
    return exchange(m_next, {});
}
ByteString DirIterator::next_path()
{
    auto entry = next();
    return entry.has_value() ? entry->name : ByteString {};
}
ByteString DirIterator::next_full_path()
{
    return ByteString::formatted(
        "{}{}{}", m_path, m_path.ends_with('/') ? ""sv : "/"sv, next_path());
}
int DirIterator::fd() const { return m_native_fd; }
} // namespace Core
