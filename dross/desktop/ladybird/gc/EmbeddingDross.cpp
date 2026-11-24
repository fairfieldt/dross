#include <LibCore/EventLoop.h>
extern "C" void* ladybird_core_event_loop_create()
{
    return new Core::EventLoop;
}
extern "C" void ladybird_core_event_loop_destroy(void* loop)
{
    delete static_cast<Core::EventLoop*>(loop);
}
extern "C" int ladybird_core_event_loop_pump(void* loop, bool wait)
{
    return static_cast<Core::EventLoop*>(loop)->pump(
        wait ? Core::EventLoop::WaitMode::WaitForEvents
             : Core::EventLoop::WaitMode::PollForEvents);
}
