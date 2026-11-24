// SPDX-License-Identifier: BSD-2-Clause
#include <ImageDecoder/ControlConnection.h>
#include <LibCore/EventLoop.h>
#include <LibIPC/Transport.h>

extern "C" int ladybird_image_decoder_main(uint32_t control)
{
    Core::EventLoop event_loop;
    auto transport = IPC::Transport::adopt_fd(static_cast<int>(control));
    if (transport.is_error())
        return 1;
    auto connection = ImageDecoder::ControlConnection::construct(transport.release_value());
    return event_loop.exec();
}
