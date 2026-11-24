// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/EventLoop.h>

extern "C" void ladybird_destroy_event_loop()
{
    // initialize_for_current_thread transfers a heap loop to its caller. Drain
    // its queued callback owners before pthread-key cleanup releases EMUTLS.
    if (Core::EventLoop::is_running())
        delete &Core::EventLoop::current();
}
