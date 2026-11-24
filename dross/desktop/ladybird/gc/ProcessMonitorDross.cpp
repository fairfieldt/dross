// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/Timer.h>
#include <AK/Tuple.h>
#include <AK/Vector.h>
#include <LibWebView/ProcessMonitor.h>

extern "C" int ladybird_child_poll(uint64_t, int64_t*);

namespace WebView {
ProcessMonitor::ProcessMonitor(Function<void(pid_t, Optional<int>)> exit_handler)
    : m_on_process_exit(move(exit_handler))
{
    // The process registry belongs to the browser event-loop thread. Polling
    // uses native monotonic timers and the Process wait state, not SIGCHLD.
    m_native_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(20), [this] {
        Vector<Tuple<pid_t, int>> exited;
        for (auto pid : m_monitored_processes) {
            i64 status = 0;
            if (ladybird_child_poll(static_cast<u64>(-static_cast<i64>(pid)), &status) == 1)
                exited.empend(pid, static_cast<int>(status));
        }
        for (auto const& result : exited) {
            auto pid = result.get<0>();
            m_monitored_processes.remove(pid);
            // Native statuses are exit codes, rather than POSIX wait words.
            m_on_process_exit(pid, result.get<1>());
        }
    });
    m_native_timer->start();
}

ProcessMonitor::~ProcessMonitor()
{
    m_native_timer->stop();
}

void ProcessMonitor::add_process(pid_t pid)
{
    if (pid < -1)
        m_monitored_processes.set(pid, AK::HashSetExistingEntryBehavior::Keep);
}
}
