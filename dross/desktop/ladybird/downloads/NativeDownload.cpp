// SPDX-License-Identifier: BSD-2-Clause
#include <LibWebView/NativeDownload.h>
#include <AK/Array.h>
#include <AK/HashMap.h>
#include <AK/Random.h>
#include <AK/RefCounted.h>
#include <AK/String.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibCore/native.h>

extern "C" int ladybird_dross_file_op(int, unsigned, u64);

namespace WebView::NativeDownloads {
// The frontend and downloader use this registry on the browser event-loop
// thread. It owns files, never paths to a parent of a user-selected file.
static HashMap<u64, NonnullOwnPtr<Core::File>>& files()
{
    static auto* table = new HashMap<u64, NonnullOwnPtr<Core::File>>;
    return *table;
}
static Optional<u64> token(LexicalPath const& path)
{
    auto text = path.string().view();
    constexpr auto prefix = "/.ladybird-download/"sv;
    if (!text.starts_with(prefix)) return {};
    auto parts = text.substring_view(prefix.length()).split_view('/');
    if (parts.size() != 2 || parts[1].is_empty() || parts[1] == "."sv || parts[1] == ".."sv) return {};
    auto id = parts[0].to_number<u64>(TrimWhitespace::No);
    if (!id.has_value() || *id == 0 || *id > NumericLimits<i64>::max()) return {};
    return id;
}
bool is_destination(LexicalPath const& path) { return path.string().view().starts_with("/.ladybird-download/"sv); }
bool has_destination(LexicalPath const& path)
{
    auto id = token(path);
    return id.has_value() && files().contains(*id);
}
void cancel(LexicalPath const& path)
{
    if (auto id = token(path); id.has_value()) files().remove(*id);
}
ErrorOr<LexicalPath> temporary_destination(LexicalPath const& destination)
{
    auto id = token(destination);
    if (!id.has_value()) return Error::from_errno(EINVAL);
    if (!files().contains(*id)) return Error::from_errno(EBADF);
    constexpr auto directory = "/.ladybird-downloads"sv;
    auto created = Core::System::mkdir(directory, 0700);
    if (created.is_error() && created.error().code() != EEXIST) return created.release_error();
    auto info = TRY(Core::System::stat(directory));
    if (!S_ISDIR(info.st_mode) || (info.st_mode & 0777) != 0700) return Error::from_errno(EACCES);
    // Retain upstream's recognized suffix so its age-based orphan sweep can
    // remove an unresumable partial left by a terminated browser process.
    return LexicalPath { ByteString::formatted("{}/transfer.{}.{}.download", directory, *id, generate_random_uuid()) };
}

class Copy final : public RefCounted<Copy> {
public:
    Copy(NonnullOwnPtr<Core::File> source, NonnullOwnPtr<Core::File> destination, LexicalPath temporary,
        Function<bool()> active, Function<void(ErrorOr<void>)> completion)
        : source(move(source)), destination(move(destination)), temporary(move(temporary)), active(move(active)), completion(move(completion)) { }
    void step()
    {
        if (!active()) { done(Error::from_errno(ECANCELED)); return; }
        Array<u8, 64 * KiB> bytes;
        auto read = source->read_some(bytes);
        if (read.is_error()) { done(read.release_error()); return; }
        if (read.value().is_empty()) {
            auto synced = ladybird_dross_file_op(destination->fd(), 0, 0);
            if (synced < 0) { done(Error::from_errno(-synced)); return; }
            done(Core::System::unlink(temporary.string()));
            return;
        }
        auto written = destination->write_until_depleted(read.value());
        if (written.is_error()) { done(written.release_error()); return; }
        // Yield between bounded copies so save completion cannot monopolize the
        // browser event loop. A cancellation is checked before every new chunk.
        Core::deferred_invoke([self = NonnullRefPtr(*this)] { self->step(); });
    }
private:
    void done(ErrorOr<void> result)
    {
        auto callback = move(completion);
        callback(move(result));
    }
    NonnullOwnPtr<Core::File> source;
    NonnullOwnPtr<Core::File> destination;
    LexicalPath temporary;
    Function<bool()> active;
    Function<void(ErrorOr<void>)> completion;
};

void finish(LexicalPath const& destination, LexicalPath const& temporary,
    Function<bool()> active, Function<void(ErrorOr<void>)> completion)
{
    auto id = token(destination);
    if (!id.has_value()) { completion(Error::from_errno(EINVAL)); return; }
    auto selected = files().take(*id);
    if (!selected.has_value()) { completion(Error::from_errno(EBADF)); return; }
    auto source = Core::File::open(temporary.string(), Core::File::OpenMode::Read);
    if (source.is_error()) { completion(source.release_error()); return; }
    auto output = selected.release_value();
    auto seek = output->seek(0, SeekMode::SetPosition);
    if (seek.is_error()) { completion(seek.release_error()); return; }
    auto truncate = output->truncate(0);
    if (truncate.is_error()) { completion(truncate.release_error()); return; }
    auto copy = adopt_ref(*new Copy(source.release_value(), move(output), temporary, move(active), move(completion)));
    Core::deferred_invoke([copy] { copy->step(); });
}
}

extern "C" i64 ladybird_download_register(u32 handle)
{
    auto descriptor = ladybird_dross_file_import(handle, 2);
    if (descriptor < 0) return descriptor;
    auto file = Core::File::adopt_fd(descriptor, Core::File::OpenMode::Write);
    if (file.is_error()) { (void)Core::System::close(descriptor); return -file.error().code(); }
    auto& files = WebView::NativeDownloads::files();
    u64 token;
    do { token = get_random<u64>() & NumericLimits<i64>::max(); } while (!token || files.contains(token));
    files.set(token, file.release_value());
    return token;
}
extern "C" void ladybird_download_cancel(u64 token)
{
    WebView::NativeDownloads::files().remove(token);
}
