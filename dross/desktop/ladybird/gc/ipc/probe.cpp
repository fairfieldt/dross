#include <AK/Atomic.h>
#include <AK/MemoryStream.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibCore/native.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibIPC/Transport.h>

extern "C" void ladybird_ipc_cpp_smoke(bool have_files)
{
    Core::EventLoop loop;
    auto timeout=Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [] { VERIFY_NOT_REACHED(); });
    timeout->start();
    auto pair=MUST(IPC::Transport::create_paired());
    auto peer=MUST(pair.remote_handle.create_transport());
    auto buffer=MUST(Core::AnonymousBuffer::create_with_size(70*KiB));
    for (size_t i=0;i<buffer.size();++i) buffer.data<u8>()[i]=i%251;
    IPC::MessageBuffer encoded;
    IPC::Encoder encoder(encoded);
    auto text=MUST(String::repeated('x',70*KiB));
    MUST(encoder.encode(text));
    for (unsigned i=0;i<160;++i) MUST(encoder.encode(buffer));
    Atomic<unsigned> observed { 0 };
    peer->set_incoming_message_observer([&](ReadonlyBytes bytes) { if (!bytes.is_empty()) observed.fetch_add(1); });
    bool received=false;
    peer->set_up_read_hook([&] {
        peer->read_as_many_messages_as_possible_without_blocking([&](IPC::Transport::Message&& message) {
            FixedMemoryStream stream(message.bytes.bytes());
            IPC::Decoder decoder(stream,message.attachments);
            VERIFY(MUST(decoder.decode<String>())==text);
            for(unsigned i=0;i<160;++i) {
                auto shared=MUST(decoder.decode<Core::AnonymousBuffer>());
                VERIFY(shared.size()==buffer.size());
                MUST(shared.validate_backing_size());
                VERIFY(shared.bytes()==buffer.bytes());
                if (i==159) shared.data<u8>()[0]=91;
            }
            VERIFY(message.attachments.is_empty());
            received=true;
        });
    });
    MUST(encoded.transfer_message(*pair.local));
    pair.local->flush();
    loop.spin_until([&]{return received;});
    VERIFY(observed.load()==1 && buffer.data<u8>()[0]==91);
    peer->set_incoming_message_observer({});
    auto transferred=MUST(peer->release_for_transfer());
    peer=MUST(transferred.create_transport());
    IPC::MessageBuffer response;
    IPC::Encoder response_encoder(response);
    MUST(response_encoder.encode(u32 {42}));
    MUST(response.transfer_message(*peer));
    peer->flush();
    pair.local->wait_until_incoming_is_current();
    bool replied=false;
    pair.local->read_as_many_messages_as_possible_without_blocking([&](IPC::Transport::Message&& message) {
        FixedMemoryStream stream(message.bytes.bytes());
        IPC::Decoder decoder(stream,message.attachments);
        VERIFY(MUST(decoder.decode<u32>())==42);
        replied=true;
    });
    VERIFY(replied);
    if(have_files) {
        auto file=MUST(Core::File::open("/ipc-file"sv,Core::File::OpenMode::ReadWrite|Core::File::OpenMode::Truncate,0600));
        MUST(file->write_until_depleted("file grant"sv.bytes()));
        MUST(file->seek(0,SeekMode::SetPosition));
        auto grant=IPC::File::adopt_file(move(file));
        IPC::MessageBuffer message;
        IPC::Encoder file_encoder(message);
        MUST(file_encoder.encode(grant));
        MUST(message.transfer_message(*peer));
        peer->flush();
        pair.local->wait_until_incoming_is_current();
        bool read_file=false;
        pair.local->read_as_many_messages_as_possible_without_blocking([&](IPC::Transport::Message&& message) {
            FixedMemoryStream stream(message.bytes.bytes());
            IPC::Decoder decoder(stream,message.attachments);
            auto received=MUST(decoder.decode<IPC::File>());
            auto id=ladybird_dross_file_import(static_cast<uint32_t>(received.take_fd()),1);
            VERIFY(id>=0);
            auto file=MUST(Core::File::adopt_fd(id,Core::File::OpenMode::Read));
            auto bytes=MUST(file->read_until_eof());
            VERIFY(StringView(bytes)=="file grant"sv);
            read_file=true;
        });
        VERIFY(read_file);
    }
    peer->close_after_sending_all_pending_messages();
    pair.local->wait_until_readable();
    VERIFY(pair.local->read_as_many_messages_as_possible_without_blocking([](auto&&) { VERIFY_NOT_REACHED(); })==IPC::Transport::ShouldShutdown::Yes);
    timeout->stop();
}
