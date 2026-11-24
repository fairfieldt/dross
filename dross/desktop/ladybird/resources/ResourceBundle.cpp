// SPDX-License-Identifier: BSD-2-Clause
#include "../gc/native.h"
#include <AK/ByteReader.h>
#include <AK/Endian.h>
#include <AK/HashMap.h>
#include <AK/ScopeGuard.h>
#include <LibCore/ResourceImplementation.h>

class ResourceBundle final : public Core::ResourceImplementation {
public:
    explicit ResourceBundle(u32 memory) : m_memory(memory) { }
    ~ResourceBundle() override { ladybird_dross_handle_close(m_memory); }

    ErrorOr<void> parse()
    {
        auto memory_size = ladybird_dross_memory_size(m_memory);
        if (memory_size < 8 || memory_size > 256 * MiB) return Error::from_errno(EINVAL);
        auto duplicate = ladybird_dross_handle_duplicate(m_memory);
        if (duplicate < 0) return Error::from_errno(-duplicate);
        auto mapping = TRY(Core::MappedFile::map_from_native_handle_and_close(duplicate, "Ladybird resources"sv));
        auto bytes = mapping->bytes();
        if (bytes.size() < 8 || bytes.size() > 256 * MiB || bytes.slice(0, 4) != "LBR1"sv.bytes())
            return Error::from_errno(EINVAL);
        auto count = AK::convert_between_host_and_little_endian(ByteReader::load32(bytes.offset(4)));
        if (!count || count > 100000) return Error::from_errno(EINVAL);
        size_t cursor = 8;
        for (u32 index = 0; index < count; ++index) {
            if (bytes.size() - cursor < 16) return Error::from_errno(EINVAL);
            auto name_size = AK::convert_between_host_and_little_endian(ByteReader::load32(bytes.offset(cursor)));
            auto directory = AK::convert_between_host_and_little_endian(ByteReader::load32(bytes.offset(cursor + 4)));
            auto size = AK::convert_between_host_and_little_endian(ByteReader::load64(bytes.offset(cursor + 8)));
            cursor += 16;
            if (directory > 1 || name_size > bytes.size() - cursor || (directory && size)) return Error::from_errno(EINVAL);
            auto name = TRY(String::from_utf8(bytes.slice(cursor, name_size)));
            cursor += name_size;
            if (size > bytes.size() - cursor || m_entries.contains(name)) return Error::from_errno(EINVAL);
            if (index == 0) {
                if (!name.is_empty() || !directory) return Error::from_errno(EINVAL);
            } else {
                auto view = name.bytes_as_string_view();
                if (view.is_empty() || view.contains('\0')) return Error::from_errno(EINVAL);
                for (auto component : view.split_view('/', SplitBehavior::KeepEmpty)) {
                    if (component.is_empty() || component == "."sv || component == ".."sv) return Error::from_errno(EINVAL);
                }
                auto slash = view.find_last('/');
                auto parent = TRY(String::from_utf8(slash.has_value() ? view.substring_view(0, slash.value()) : ""sv));
                auto found = m_entries.find(parent);
                if (found == m_entries.end() || !found->value.directory) return Error::from_errno(EINVAL);
            }
            TRY(m_entries.try_set(move(name), Entry { cursor, size, directory != 0 }));
            cursor += size;
        }
        // Native boot modules are padded to a page. Nothing else may follow the
        // declared records, and padding cannot conceal a second archive.
        if (bytes.size() - cursor >= PAGE_SIZE) return Error::from_errno(EINVAL);
        for (auto byte : bytes.slice(cursor)) { if (byte) return Error::from_errno(EINVAL); }
        return {};
    }

private:
    struct Entry { size_t offset; size_t size; bool directory; };
    u32 m_memory;
    HashMap<String, Entry> m_entries;

    ErrorOr<NonnullRefPtr<Core::Resource>> load_from_resource_scheme_uri(StringView uri) override
    {
        auto path = TRY(String::from_utf8(uri.substring_view("resource://"sv.length())));
        auto entry = m_entries.find(path);
        if (entry == m_entries.end()) return Error::from_errno(ENOENT);
        if (entry->value.directory) return make_directory_resource(move(path), 0);
        auto duplicate = ladybird_dross_handle_duplicate(m_memory);
        if (duplicate < 0) return Error::from_errno(-duplicate);
        auto data = TRY(Core::MappedFile::map_from_native_handle_range_and_close(duplicate, uri, entry->value.offset, entry->value.size));
        return make_resource(move(path), move(data), 0);
    }

    Vector<String> child_names_for_resource_scheme(Core::Resource const& resource) override
    {
        auto uri = resource.uri();
        auto path = uri.bytes_as_string_view().substring_view("resource://"sv.length());
        auto prefix = path.is_empty() ? String {} : MUST(String::formatted("{}/", path));
        Vector<String> result;
        for (auto const& entry : m_entries) {
            auto name = entry.key.bytes_as_string_view();
            if (!name.starts_with(prefix.bytes_as_string_view())) continue;
            auto child = name.substring_view(prefix.byte_count());
            if (!child.is_empty() && !child.contains('/')) result.append(MUST(String::from_utf8(child)));
        }
        return result;
    }

    String filesystem_path_for_resource_scheme(String const& path) override
    {
        // A stable URI identifies a bundled font; it is never a host file path.
        return MUST(String::formatted("resource://{}", path));
    }
};

// Consumes one owned native Memory capability on every path.
extern "C" int ladybird_install_resources(u32 memory)
{
    auto resources = make<ResourceBundle>(memory);
    auto result = resources->parse();
    if (result.is_error()) return result.error().is_errno() ? -result.error().code() : -EINVAL;
    Core::ResourceImplementation::install(move(resources));
    return 0;
}
