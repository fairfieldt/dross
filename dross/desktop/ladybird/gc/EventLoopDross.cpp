#include "EventLoopDross.h"
#include "native.h"
#include <AK/HashMap.h>
#include <AK/WeakPtr.h>
#include <AK/NonnullRefPtr.h>
#include <LibCore/EventReceiver.h>
#include <LibCore/Notifier.h>
#include <LibCore/native-network.h>
#include <LibCore/ThreadEventQueue.h>
#include <pthread.h>

namespace Core {
namespace {
struct TimerEntry {
    WeakPtr<EventReceiver> receiver;
    u64 generation;
    u64 interval;
    u64 deadline;
    bool reload;
};
struct Watcher {
    u64 subscription;
    WeakPtr<Notifier> notifier;
    pid_t process { 0 };
    Function<void(pid_t)> on_exit;
};
struct State {
    uint32_t queue;
    Atomic<bool> wake_pending { false };
    HashMap<intptr_t, TimerEntry> timers;
    HashMap<u64, Watcher> watchers;
    Vector<u64> rearm;
    u64 next_id { 1 };
    State() { auto result = ladybird_dross_queue_create(); VERIFY(result > 0); queue = result; }
    ~State() { VERIFY(ladybird_dross_handle_close(queue) == 0); }
    void wake() {
        if (!wake_pending.exchange(true)) {
            auto result = ladybird_dross_post(queue);
            VERIFY(result == 0);
        }
    }
};
State*& thread_state() { static thread_local State* state = nullptr; return state; }
State& state() { VERIFY(thread_state()); return *thread_state(); }

class Loop final : public EventLoopImplementation {
public:
    Loop() { VERIFY(!thread_state()); thread_state() = &m_state; }
    ~Loop() {
        ThreadEventQueue::destroy_current();
        thread_state() = nullptr;
    }
    int exec() override {
        while (!was_exit_requested()) pump(PumpMode::WaitForEvents);
        return exit_code_if_requested().value_or(0);
    }
    void quit(int code) override { request_exit(code); wake(); }
    void wake() override { m_state.wake(); }
    size_t pump(PumpMode mode) override {
        u64 deadline = UINT64_MAX;
        for (auto const& item : m_state.timers) deadline = min(deadline, item.value.deadline);
        if (mode == PumpMode::DontWaitForEvents || m_thread_event_queue.has_pending_events() || was_exit_requested())
            deadline = ladybird_dross_clock();
        LadybirdDrossEvent events[64];
        // Rearm only registrations that still exist; cancelled observations can
        // remain queued, but their unique keys cannot address replacement watches.
        auto rearm = move(m_state.rearm);
        auto count = ladybird_dross_event_wait(m_state.queue, rearm.data(), rearm.size(), events, 64, deadline);
        VERIFY(count >= 0);
        for (int i = 0; i < count; ++i) {
            auto const& event = events[i];
            if (!event.key) { m_state.wake_pending.store(false); continue; }
            auto found = m_state.watchers.find(event.key);
            if (found == m_state.watchers.end()) continue;
            if (event.observed & (1ull << 62)) {
                if (auto notifier = found->value.notifier.strong_ref())
                    m_thread_event_queue.post_event(notifier.ptr(), Event::NotifierActivation);
                m_state.watchers.remove(found);
                continue;
            }
            if (found->value.on_exit) {
                auto callback = move(found->value.on_exit);
                auto process = found->value.process;
                VERIFY(ladybird_dross_cancel(m_state.queue, found->value.subscription) == 0);
                m_state.watchers.remove(found);
                m_thread_event_queue.deferred_invoke([callback = move(callback), process] { callback(process); });
            } else if (auto notifier = found->value.notifier.strong_ref()) {
                m_thread_event_queue.post_event(notifier.ptr(), Event::NotifierActivation);
                m_state.rearm.append(event.subscription);
            }
        }
        auto now = ladybird_dross_clock();
        Vector<intptr_t> expired;
        for (auto& item : m_state.timers) {
            if (item.value.deadline > now) continue;
            if (auto receiver = item.value.receiver.strong_ref())
                m_thread_event_queue.post_timer_event(receiver.ptr(), item.value.generation);
            if (item.value.reload && item.value.receiver) {
                item.value.deadline = now > UINT64_MAX - item.value.interval ? UINT64_MAX : now + item.value.interval;
            } else expired.append(item.key);
        }
        for (auto id : expired) m_state.timers.remove(id);
        return m_thread_event_queue.process();
    }
private:
    State m_state;
};
}
NonnullOwnPtr<EventLoopImplementation> EventLoopManagerDross::make_implementation() { return make<Loop>(); }
intptr_t EventLoopManagerDross::register_timer(EventReceiver& receiver, AK::Duration interval, bool reload) {
    auto& s = state();
    auto id = s.next_id++;
    VERIFY(id && id <= INTPTR_MAX);
    auto nanoseconds = max<i64>(0, interval.to_nanoseconds());
    auto now = ladybird_dross_clock();
    auto deadline = now > UINT64_MAX - nanoseconds ? UINT64_MAX : now + nanoseconds;
    s.timers.set(id, TimerEntry { receiver, receiver.timer_generation(), static_cast<u64>(nanoseconds), deadline, reload });
    return id;
}
void EventLoopManagerDross::unregister_timer(intptr_t id) { state().timers.remove(id); }
void EventLoopManagerDross::register_notifier(Notifier& notifier) {
    auto& s = state();
    VERIFY(!notifier.owner_thread().is_valid() || notifier.owner_thread().is_current_thread());
    notifier.set_owner_thread(AK::ThreadID::current());
    u64 signals = 0;
    auto type = notifier.type();
    bool socket = notifier.backend() == Notifier::Backend::NativeSocket;
    if (has_flag(type, NotificationType::Read)) signals |= socket ? (1ull << 8) | (1ull << 10) | (1ull << 11) : (1ull << 0) | (1ull << 2);
    if (has_flag(type, NotificationType::Write)) signals |= socket ? (1ull << 9) | (1ull << 10) | (1ull << 11) : (1ull << 1) | (1ull << 2);
    if (has_flag(type, NotificationType::HangUp)) signals |= socket ? (1ull << 11) : (1ull << 2);
    if (has_flag(type, NotificationType::Error)) signals |= socket ? (1ull << 10) : (1ull << 2);
    VERIFY(signals);
    auto id = s.next_id++;
    auto sub = socket ? ladybird_dross_socket_subscribe(s.queue, notifier.fd(), signals, id)
                      : ladybird_dross_subscribe(s.queue, static_cast<uint32_t>(notifier.fd()), signals, id);
    VERIFY(sub > 0);
    s.watchers.set(id, Watcher { static_cast<u64>(sub), notifier, 0, {} });
}
void EventLoopManagerDross::unregister_notifier(Notifier& notifier) {
    auto& s = state();
    VERIFY(notifier.owner_thread().is_current_thread());
    for (auto const& item : s.watchers) {
        if (item.value.notifier.ptr() != &notifier) continue;
        auto sub = item.value.subscription;
        VERIFY(ladybird_dross_cancel(s.queue, sub) == 0);
        s.rearm.remove_all_matching([sub](auto value) { return value == sub; });
        s.watchers.remove(item.key);
        return;
    }
}
void EventLoopManagerDross::did_post_event() { if (thread_state()) state().wake(); }
int EventLoopManagerDross::register_signal(int, Function<void(int)>) { VERIFY_NOT_REACHED(); }
void EventLoopManagerDross::unregister_signal(int) { VERIFY_NOT_REACHED(); }
void EventLoopManagerDross::register_process(pid_t process, Function<void(pid_t)> callback) {
    auto& s = state();
    auto id = s.next_id++;
    auto sub = ladybird_dross_subscribe(s.queue, static_cast<uint32_t>(process), 1ull << 4, id);
    VERIFY(sub > 0);
    s.watchers.set(id, Watcher { static_cast<u64>(sub), {}, process, move(callback) });
}
void EventLoopManagerDross::unregister_process(pid_t process) {
    auto& s = state();
    for (auto const& item : s.watchers) {
        if (!item.value.on_exit || item.value.process != process) continue;
        VERIFY(ladybird_dross_cancel(s.queue, item.value.subscription) == 0);
        s.watchers.remove(item.key);
        return;
    }
}
}
