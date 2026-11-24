#pragma once
#include <AK/NonnullOwnPtr.h>
#include <AK/Stream.h>

namespace Core {
// Owns a raw native channel capability. This is not a Core::File descriptor.
// CHANNEL_READ_BYTES keeps partial-message tails in the kernel, so read
// readiness remains accurate even while the consumer pauses delivery.
class NativeChannelStream final : public Stream {
public:
    static NonnullOwnPtr<NativeChannelStream> adopt_handle(int handle)
    {
        return make<NativeChannelStream>(handle);
    }
    static ErrorOr<size_t> transfer_file(int file_id, int channel_handle,
        size_t offset, size_t length);
    explicit NativeChannelStream(int handle)
        : m_handle(handle)
    {
    }
    ~NativeChannelStream() override { close(); }
    ErrorOr<Bytes> read_some(Bytes) override;
    ErrorOr<size_t> write_some(ReadonlyBytes) override;
    bool is_eof() const override { return m_eof; }
    bool is_open() const override { return m_handle != -1; }
    void close() override;

private:
    int m_handle { -1 };
    bool m_eof { false };
};
} // namespace Core
