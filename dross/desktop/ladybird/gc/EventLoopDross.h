#pragma once
#include <AK/NonnullOwnPtr.h>
#include <AK/Time.h>
#include <LibCore/EventLoopImplementation.h>
namespace Core {
class EventLoopManagerDross final : public EventLoopManager {
public:
    virtual NonnullOwnPtr<EventLoopImplementation> make_implementation() override;
    virtual intptr_t register_timer(EventReceiver&, AK::Duration, bool) override;
    virtual void unregister_timer(intptr_t) override;
    virtual void register_notifier(Notifier&) override;
    virtual void unregister_notifier(Notifier&) override;
    virtual void did_post_event() override;
    virtual int register_signal(int, Function<void(int)>) override;
    virtual void unregister_signal(int) override;
    virtual void register_process(pid_t, Function<void(pid_t)>) override;
    virtual void unregister_process(pid_t) override;
};
using EventLoopManagerPlatform = EventLoopManagerDross;
}
