#include <AK/Atomic.h>
#include <AK/JsonObject.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/DirIterator.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/MappedFile.h>
#include <LibCore/NativeChannelStream.h>
#include <LibCore/Notifier.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibCore/native.h>
#include <LibGC/Heap.h>
#include <LibGC/PrimitiveStorage.h>
#include <LibGC/Root.h>
#include <LibGC/Weak.h>
#include <LibGC/WeakInlines.h>
#include <LibThreading/Thread.h>

namespace {
Atomic<unsigned> live { 0 };
Atomic<unsigned> tls_destruction_order { 0 };
struct TlsProbe {
    unsigned value;
    ~TlsProbe();
};
TlsProbe& first_tls()
{
    static thread_local TlsProbe probe { 1 };
    return probe;
}
TlsProbe& second_tls()
{
    static thread_local TlsProbe probe { 2 };
    return probe;
}
TlsProbe& late_tls()
{
    static thread_local TlsProbe probe { 3 };
    return probe;
}
TlsProbe::~TlsProbe()
{
    VERIFY(first_tls().value == 1);
    auto order = tls_destruction_order.load();
    tls_destruction_order.store(order * 10 + value);
    if (value == 2)
        VERIFY(late_tls().value == 3);
}
class ProbeCell final : public GC::Cell {
    GC_CELL(ProbeCell, GC::Cell);
    GC_DECLARE_ALLOCATOR(ProbeCell);

public:
    ~ProbeCell() override { live.fetch_sub(1); }
    GC::Ptr<ProbeCell> next;

private:
    ProbeCell() { live.fetch_add(1); }
    void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(next);
    }
};
GC_DEFINE_ALLOCATOR(ProbeCell);
void churn()
{
    GC::Heap heap([](auto&) { });
    auto root = GC::make_root(heap.allocate<ProbeCell>());
    GC::Weak<ProbeCell> weak;
    for (unsigned i = 0; i < 3000; ++i) {
        auto cell = heap.allocate<ProbeCell>();
        cell->next = root.cell();
        root = GC::make_root(cell);
    }
    weak = root.cell();
    heap.collect_garbage();
    VERIFY(weak.ptr() && live.load() == 3001);
    root = {};
    heap.collect_garbage_without_scanning_the_stack();
    heap.collect_garbage_and_return_memory_to_system();
    VERIFY(!weak.ptr() && live.load() == 0);
}
} // namespace
extern "C" void ladybird_gc_smoke()
{
    Core::EventLoop loop;
    for (unsigned i = 0; i < 4; ++i)
        churn();
    auto& storage = GC::PrimitiveStorage::the();
    auto handle = MUST(
        storage.try_allocate(8, GC::PrimitiveStorage::ZeroFillNewBytes::Yes));
    for (unsigned i = 0; i < 8; ++i)
        storage.data(handle)[i] = i + 1;
    MUST(storage.try_resize(handle, 128 * KiB,
        GC::PrimitiveStorage::ZeroFillNewBytes::Yes));
    for (unsigned i = 0; i < 8; ++i)
        VERIFY(storage.data(handle)[i] == i + 1);
    for (unsigned i = 8; i < 128 * KiB; ++i)
        VERIFY(storage.data(handle)[i] == 0);
    storage.free(handle);
    VERIFY(!storage.is_valid(handle));
    unsigned ticks = 0;
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(1),
        [&] { ++ticks; });
    timer->start();
    loop.spin_until([&] { return ticks >= 3; });
    timer->stop();
    bool posted = false;
    auto worker = Threading::Thread::construct("NativeGC"sv, [&]() -> intptr_t {
        Core::EventLoop worker_loop;
        churn();
        loop.deferred_invoke([&] { posted = true; });
        return 0;
    });
    worker->start();
    loop.spin_until([&] { return posted; });
    MUST(worker->join());
    VERIFY(live.load() == 0);
    auto tls_worker = Threading::Thread::construct("NativeTLS"sv, []() -> intptr_t {
        VERIFY(first_tls().value == 1 && second_tls().value == 2);
        return 0;
    });
    tls_worker->start();
    MUST(tls_worker->join());
    VERIFY(tls_destruction_order.load() == 231);
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(16391));
    for (size_t i = 0; i < buffer.size(); ++i)
        buffer.data<u8>()[i] = i % 251;
    auto copy = MUST(buffer.snapshot(7, 16384));
    MUST(copy.validate_backing_size());
    for (size_t i = 0; i < copy.size(); ++i)
        VERIFY(copy.data<u8>()[i] == (i + 7) % 251);
    buffer.data<u8>()[7] = 0;
    VERIFY(copy.data<u8>()[0] == 7);
    auto memory_copy = ladybird_dross_handle_duplicate(static_cast<uint32_t>(buffer.fd()));
    VERIFY(memory_copy > 0);
    auto mapped = MUST(Core::MappedFile::map_from_native_handle_range_and_close(
        static_cast<int>(memory_copy), "native buffer"sv, 7, 16384,
        Core::MappedFile::Mode::ReadWrite));
    VERIFY(mapped->bytes() == buffer.bytes().slice(7, 16384));
    static_cast<u8*>(mapped->data())[0] = 123;
    VERIFY(buffer.data<u8>()[7] == 0);
    VERIFY(buffer.snapshot(buffer.size(), 1).is_error());
    auto empty = MUST(Core::AnonymousBuffer::create_with_size(0));
    VERIFY(empty.is_valid() && empty.size() == 0);
    MUST(empty.validate_backing_size());
    auto short_handle = ladybird_dross_memory_create(4096);
    VERIFY(short_handle > 0);
    VERIFY(Core::AnonymousBuffer::create_from_anon_fd(
        static_cast<int>(short_handle), 8192)
            .is_error());
    uint32_t read_handle, write_handle;
    VERIFY(ladybird_dross_channel_pair(&read_handle, &write_handle) == 0);
    auto reader = Core::NativeChannelStream::adopt_handle(static_cast<int>(read_handle));
    auto writer = Core::NativeChannelStream::adopt_handle(static_cast<int>(write_handle));
    auto stream_data = MUST(ByteBuffer::create_uninitialized(16 * KiB));
    for (size_t i = 0; i < stream_data.size(); ++i)
        stream_data[i] = i % 251;
    MUST(writer->write_until_depleted(stream_data));
    writer->close();
    size_t stream_read = 0;
    auto notifier = Core::Notifier::construct(static_cast<int>(read_handle),
        Core::NotificationType::Read);
    notifier->on_activation = [&] {
        u8 part[17];
        while (true) {
            auto result = reader->read_some(part);
            if (result.is_error()) {
                VERIFY(result.error().code() == EAGAIN);
                break;
            }
            auto bytes = result.release_value();
            for (auto byte : bytes)
                VERIFY(byte == (stream_read++ % 251));
            if (bytes.is_empty())
                break;
        }
        if (reader->is_eof())
            notifier->set_enabled(false);
    };
    loop.spin_until([&] { return reader->is_eof(); });
    VERIFY(stream_read == stream_data.size());
}
extern "C" void ladybird_core_file_smoke()
{
    Core::EventLoop loop;
    auto made = Core::System::mkdir("/ladybird-test"sv, 0755);
    VERIFY(!made.is_error() || made.error().code() == EEXIST);
    {
        auto file = MUST(Core::File::open("/ladybird-test/data"sv,
            Core::File::OpenMode::ReadWrite | Core::File::OpenMode::Truncate,
            0600));
        auto bytes = MUST(ByteBuffer::create_uninitialized(90 * KiB));
        for (size_t i = 0; i < bytes.size(); ++i)
            bytes[i] = i % 251;
        MUST(file->write_until_depleted(bytes));
        VERIFY(MUST(file->stat()).st_size == static_cast<off_t>(bytes.size()));
        MUST(file->seek(0, SeekMode::SetPosition));
        auto read = MUST(file->read_until_eof());
        VERIFY(read.bytes() == bytes.bytes());
        MUST(file->seek(0, SeekMode::SetPosition));
        auto transferred = ladybird_dross_file_export(file->fd());
        VERIFY(transferred > 0);
        auto imported_id = ladybird_dross_file_import(static_cast<uint32_t>(transferred), 1);
        VERIFY(imported_id >= 0);
        auto imported = MUST(Core::File::adopt_fd(imported_id, Core::File::OpenMode::Read));
        u8 first[10], second[10];
        MUST(file->read_until_filled({ first, sizeof(first) }));
        MUST(imported->read_until_filled({ second, sizeof(second) }));
        for (unsigned i = 0; i < 10; ++i) {
            VERIFY(first[i] == i);
            VERIFY(second[i] == i + 10);
        }
        MUST(file->truncate(100));
        VERIFY(MUST(file->stat()).st_size == 100);
        auto snapshot = MUST(Core::MappedFile::map(
            "/ladybird-test/data"sv, Core::MappedFile::Mode::ReadWrite));
        VERIFY(snapshot->bytes().size() == 100 && snapshot->bytes()[1] == 1);
        static_cast<u8*>(snapshot->data())[1] = 99;
        MUST(file->seek(0, SeekMode::SetPosition));
        auto persisted = MUST(file->read_until_eof());
        VERIFY(persisted[1] == 1);
        uint32_t read_channel, write_channel;
        VERIFY(ladybird_dross_channel_pair(&read_channel, &write_channel) == 0);
        auto channel_reader = Core::NativeChannelStream::adopt_handle(static_cast<int>(read_channel));
        auto channel_writer = Core::NativeChannelStream::adopt_handle(
            static_cast<int>(write_channel));
        VERIFY(MUST(Core::NativeChannelStream::transfer_file(
                   file->fd(), static_cast<int>(write_channel), 7, 31))
            == 31);
        u8 transferred_bytes[31];
        MUST(channel_reader->read_until_filled(transferred_bytes));
        for (size_t i = 0; i < sizeof(transferred_bytes); ++i)
            VERIFY(transferred_bytes[i] == i + 7);
        VERIFY(MUST(file->tell()) == 100);
        VERIFY(Core::NativeChannelStream::transfer_file(
            file->fd(), static_cast<int>(write_channel), 100, 1)
                .is_error());
    }
    {
        auto readonly = MUST(
            Core::File::open("/ladybird-test/data"sv, Core::File::OpenMode::Read));
        auto transferred = ladybird_dross_file_export(readonly->fd());
        VERIFY(transferred > 0);
        auto imported_id = ladybird_dross_file_import(static_cast<uint32_t>(transferred), 3);
        VERIFY(imported_id >= 0);
        auto imported = MUST(
            Core::File::adopt_fd(imported_id, Core::File::OpenMode::ReadWrite));
        u8 byte = 0;
        VERIFY(imported->write_some({ &byte, 1 }).is_error());
    }
    VERIFY(
        Core::File::open("../secret"sv, Core::File::OpenMode::Read).is_error());
    MUST(Core::System::link("/ladybird-test/data"sv, "/ladybird-test/hard"sv));
    MUST(Core::System::symlink("data"sv, "/ladybird-test/symbolic"sv));
    VERIFY(MUST(Core::System::readlink("/ladybird-test/symbolic"sv)) == "data");
    u8 canonical[4096];
    auto canonical_name = "/ladybird-test/symbolic"sv;
    auto canonical_length = ladybird_dross_realpath(
        reinterpret_cast<u8 const*>(
            canonical_name.characters_without_null_termination()),
        canonical_name.length(), canonical, sizeof(canonical));
    VERIFY(canonical_length > 0);
    VERIFY(StringView(reinterpret_cast<char const*>(canonical),
               canonical_length)
        == "/ladybird-test/data"sv);
    VERIFY(MUST(Core::System::stat("/ladybird-test/hard"sv)).st_ino == MUST(Core::System::stat("/ladybird-test/data"sv)).st_ino);
    timespec times[2] { { 1700000000, 123456789 }, { 1700000000, 987654321 } };
    MUST(Core::System::utimensat(AT_FDCWD, "/ladybird-test/data"sv, times, 0));
    auto timestamped = MUST(Core::System::stat("/ladybird-test/data"sv));
    VERIFY(timestamped.st_atim.tv_sec == times[0].tv_sec && timestamped.st_atim.tv_nsec == times[0].tv_nsec);
    VERIFY(timestamped.st_mtim.tv_sec == times[1].tv_sec && timestamped.st_mtim.tv_nsec == times[1].tv_nsec);
    MUST(Core::System::unlink("/ladybird-test/hard"sv));
    MUST(Core::System::unlink("/ladybird-test/symbolic"sv));
    auto log = MUST(Core::StatsLog::create("/ladybird-test/stats"sv, "probe"sv));
    JsonObject event;
    event.set("answer"sv, 42);
    log->event("native"sv, move(event));
    auto path = ByteString(log->path());
    log = nullptr;
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto bytes = MUST(file->read_until_eof());
    auto value = MUST(JsonValue::from_string(StringView(bytes)));
    VERIFY(value.as_object()
               .get_object("data"sv)
               ->get_integer<int>("answer"sv)
               .value()
        == 42);
    Core::DirIterator directory("/ladybird-test", Core::DirIterator::SkipDots);
    VERIFY(!directory.has_error());
    bool found_data = false, found_stats = false;
    while (directory.has_next()) {
        auto entry = directory.next();
        VERIFY(entry->inode_number != 0);
        if (entry->name == "data") {
            VERIFY(entry->type == Core::DirectoryEntry::Type::File);
            found_data = true;
        }
        if (entry->name == "stats") {
            VERIFY(entry->type == Core::DirectoryEntry::Type::Directory);
            found_stats = true;
        }
    }
    VERIFY(!directory.has_error() && found_data && found_stats);
}
