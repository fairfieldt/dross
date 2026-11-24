#include "TransportNative.h"
#include <LibCore/Notifier.h>
#include <LibCore/native.h>

namespace IPC {
ErrorOr<TransportNative::Paired> TransportNative::create_paired()
{
    uint32_t remote;
    auto* transport = ladybird_ipc_native_pair(&remote);
    if (!transport)
        return Error::from_string_literal("Cannot create native IPC transport");
    return Paired { make<TransportNative>(transport), TransportHandle { File::adopt_fd(static_cast<int>(remote)) } };
}
ErrorOr<NonnullOwnPtr<TransportNative>> TransportNative::adopt_fd(int raw)
{
    auto* transport = ladybird_ipc_native_adopt(static_cast<uint32_t>(raw));
    if (!transport)
        return Error::from_string_literal("Cannot adopt native IPC channel");
    return make<TransportNative>(transport);
}
ErrorOr<NonnullOwnPtr<TransportNative>> TransportNative::adopt_fd(int raw, ByteBuffer bytes, Vector<Attachment> attachments)
{
    // Native channels preserve complete frames and release waits for the parser;
    // there can be no unprocessed byte stream in a transferred native endpoint.
    if (!bytes.is_empty() || !attachments.is_empty()) {
        ladybird_dross_handle_close(static_cast<uint32_t>(raw));
        return Error::from_string_literal("A native transport cannot carry partial stream state");
    }
    return adopt_fd(raw);
}
TransportNative::TransportNative(LadybirdNativeTransport* transport) : m_transport(transport) { VERIFY(transport); }
TransportNative::~TransportNative()
{
    m_notifier.clear();
    ladybird_ipc_native_destroy(m_transport);
}
void TransportNative::set_up_read_hook(Function<void()> hook)
{
    m_on_read = move(hook);
    m_notifier = Core::Notifier::construct(static_cast<int>(ladybird_ipc_native_notification(m_transport)), Core::NotificationType::Read);
    m_notifier->on_activation = [this] { if (m_on_read) m_on_read(); };
}
void TransportNative::set_incoming_message_observer(Function<void(ReadonlyBytes)> observer)
{
    // Wait for the previous callback before replacing its C++ storage.
    ladybird_ipc_native_observe(m_transport, nullptr, nullptr);
    m_observer = move(observer);
    if (m_observer)
        ladybird_ipc_native_observe(m_transport, &m_observer, [](void* context, uint8_t const* bytes, size_t length) {
            (*static_cast<Function<void(ReadonlyBytes)>*>(context))({ bytes, length });
        });
}
bool TransportNative::is_open() const { return ladybird_ipc_native_open(m_transport); }
void TransportNative::close() { ladybird_ipc_native_close(m_transport, false); }
void TransportNative::close_after_sending_all_pending_messages() { ladybird_ipc_native_close(m_transport, true); }
void TransportNative::wait_until_readable(Optional<MonotonicTime> deadline)
{
    if (m_pending.is_empty())
        ladybird_ipc_native_wait(m_transport, deadline.has_value() ? deadline->nanoseconds() : UINT64_MAX);
}
void TransportNative::interrupt_wait_until_readable() { ladybird_ipc_native_interrupt(m_transport); }
void TransportNative::flush() { ladybird_ipc_native_flush(m_transport); }
void TransportNative::wait_until_incoming_is_current()
{
    ladybird_ipc_native_synchronize(m_transport, &m_pending, collect_message);
}
ErrorOr<void> TransportNative::post_message(MessageDataType bytes, Vector<Attachment>& attachments)
{
    Vector<uint32_t> handles;
    TRY(handles.try_ensure_capacity(attachments.size()));
    for (auto& attachment : attachments)
        handles.unchecked_append(static_cast<uint32_t>(attachment.to_fd()));
    attachments.clear();
    if (!ladybird_ipc_native_post(m_transport, bytes.data(), bytes.size(), handles.data(), handles.size()))
        return Error::from_string_literal("The native IPC transport takes no more messages");
    return {};
}
void TransportNative::collect_message(void* context, uint8_t const* bytes, size_t length, uint32_t const* handles, size_t count)
{
    auto message = make<Message>();
    Vector<u8> data;
    MUST(data.try_append(bytes, length));
    message->bytes = ReceivedMessageBytes::from_vector(move(data));
    for (size_t i = 0; i < count; ++i)
        message->attachments.enqueue(Attachment::from_fd(static_cast<int>(handles[i])));
    static_cast<Vector<NonnullOwnPtr<Message>>*>(context)->append(move(message));
}
TransportNative::ShouldShutdown TransportNative::read_as_many_messages_as_possible_without_blocking(Function<void(Message&&)>&& callback)
{
    while (ladybird_ipc_native_receive(m_transport, &m_pending, collect_message)) { }
    auto eof = ladybird_ipc_native_eof(m_transport);
    auto messages = move(m_pending);
    for (auto& message : messages)
        callback(move(*message));
    return eof ? ShouldShutdown::Yes : ShouldShutdown::No;
}
ErrorOr<TransportHandle> TransportNative::release_for_transfer()
{
    uint32_t raw;
    if (!ladybird_ipc_native_release(m_transport, &raw))
        return Error::from_string_literal("The native IPC transport was already transferred");
    return TransportHandle { File::adopt_fd(static_cast<int>(raw)) };
}
}
