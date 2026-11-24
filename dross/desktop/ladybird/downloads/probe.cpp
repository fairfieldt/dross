#include <LibWebView/NativeDownload.h>
#include <AK/ByteBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibCore/native.h>
#include <stdio.h>
#include <unistd.h>

extern "C" int ladybird_download_probe()
{
    Core::EventLoop loop;
    auto selected = MUST(Core::File::open("/selected.bin"sv, Core::File::OpenMode::ReadWrite | Core::File::OpenMode::Truncate, 0600));
    auto source = MUST(ByteBuffer::create_uninitialized(192 * KiB + 37));
    for (size_t i = 0; i < source.size(); ++i) source[i] = i % 251;
    for (int iteration = 0; iteration < 3; ++iteration) {
        auto exported = ladybird_dross_file_export(selected->fd());
        if (exported < 0) return 1;
        auto token = ladybird_download_register(exported);
        if (token <= 0) return 2;
        LexicalPath destination { ByteString::formatted("/.ladybird-download/{}/selected.bin", token) };
        auto temporary = MUST(WebView::NativeDownloads::temporary_destination(destination));
        if ((MUST(Core::System::stat("/.ladybird-downloads"sv)).st_mode & 0777) != 0700) return 3;
        {
            auto staged = MUST(Core::File::open(temporary.string(), Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew, 0600));
            MUST(staged->write_until_depleted(source.bytes()));
        }
        if (iteration == 1) ladybird_download_cancel(token);
        bool done = false;
        int error = 0, chunks = 0;
        WebView::NativeDownloads::finish(destination, temporary,
            [&] { return iteration != 2 || ++chunks < 2; },
            [&](ErrorOr<void> result) { error = result.is_error() ? result.error().code() : 0; done = true; });
        for (int retry = 0; !done && retry < 10000; ++retry) {
            loop.pump(Core::EventLoop::WaitMode::PollForEvents); usleep(1000);
        }
        if (!done || WebView::NativeDownloads::has_destination(destination)) return 4;
        if (iteration == 0) {
            if (error) return 5;
            MUST(selected->seek(0, SeekMode::SetPosition));
            auto actual = MUST(selected->read_until_eof());
            if (actual.bytes() != source.bytes()) return 6;
            if (!Core::System::stat(temporary.string()).is_error()) return 7;
        } else {
            if (error != (iteration == 1 ? EBADF : ECANCELED)) return 8;
            auto size = MUST(selected->stat()).st_size;
            if (iteration == 1 ? size != static_cast<off_t>(source.size()) : (size <= 0 || size > 64 * KiB)) {
                warnln("cancel iteration {}: destination size {}", iteration, size);
                return 9;
            }
            MUST(selected->seek(0, SeekMode::SetPosition));
            auto prefix = MUST(selected->read_until_eof());
            if (prefix.bytes() != source.bytes().trim(prefix.size())) return 10;
            MUST(Core::System::unlink(temporary.string()));
        }
    }
    MUST(Core::System::unlink("/selected.bin"sv));
    MUST(Core::System::rmdir("/.ladybird-downloads"sv));
    return 0;
}
