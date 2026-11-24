#include <LibCore/native.h>
#include <LibIPC/StartupTransport.h>
#include <LibIPC/Transport.h>

namespace IPC {
ErrorOr<NonnullOwnPtr<Transport>> take_over_startup_transport(StringView)
{
    auto raw = ladybird_dross_take_startup_transport();
    if (raw < 0)
        return Error::from_errno(-raw);
    return Transport::adopt_fd(static_cast<int>(static_cast<uint32_t>(raw)));
}
}
