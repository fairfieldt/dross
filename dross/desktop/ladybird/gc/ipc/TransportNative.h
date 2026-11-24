#pragma once
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/ReceivedMessageBytes.h>
#include <LibIPC/TransportHandle.h>
#include "ipc-native.h"

namespace IPC {
class TransportNative {
    AK_MAKE_NONCOPYABLE(TransportNative);
    AK_MAKE_NONMOVABLE(TransportNative);
public:
    AK_ALLOC_WITH_KMALLOC;
    struct Paired {
        NonnullOwnPtr<TransportNative> local;
        TransportHandle remote_handle;
    };
    static ErrorOr<Paired> create_paired();
    static ErrorOr<NonnullOwnPtr<TransportNative>> adopt_fd(int);
    static ErrorOr<NonnullOwnPtr<TransportNative>> adopt_fd(int, ByteBuffer, Vector<Attachment>);
    explicit TransportNative(LadybirdNativeTransport*);
    ~TransportNative();
    void set_up_read_hook(Function<void()>);
    void set_incoming_message_observer(Function<void(ReadonlyBytes)>);
    bool is_open() const;
    void close();
    void close_after_sending_all_pending_messages();
    void wait_until_readable(Optional<MonotonicTime> = {});
    void interrupt_wait_until_readable();
    void flush();
    void wait_until_incoming_is_current();
    ErrorOr<void> post_message(MessageDataType, Vector<Attachment>&);
    enum class ShouldShutdown { No, Yes };
    struct Message {
        AK_ALLOC_WITH_KMALLOC;
        ReceivedMessageBytes bytes;
        Queue<Attachment> attachments;
    };
    ShouldShutdown read_as_many_messages_as_possible_without_blocking(Function<void(Message&&)>&&);
    ErrorOr<TransportHandle> release_for_transfer();
private:
    static void collect_message(void*, uint8_t const*, size_t, uint32_t const*, size_t);
    LadybirdNativeTransport* m_transport;
    RefPtr<Core::Notifier> m_notifier;
    Function<void()> m_on_read;
    Function<void(ReadonlyBytes)> m_observer;
    Vector<NonnullOwnPtr<Message>> m_pending;
};
}
