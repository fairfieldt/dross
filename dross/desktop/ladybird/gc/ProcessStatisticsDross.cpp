// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/native.h>

extern "C" int ladybird_child_info(uint64_t, uint64_t*, uint64_t*) __attribute__((weak));

namespace Core::Platform {
static Optional<ProcessResourceUsage> read_usage(ProcessInfo const& process)
{
    if (process.pid >= -1 || !ladybird_child_info)
        return {};
    u64 cpu_ns = 0;
    u64 memory = 0;
    if (ladybird_child_info(static_cast<u64>(-static_cast<i64>(process.pid)), &cpu_ns, &memory) < 0)
        return {};
    return ProcessResourceUsage { cpu_ns / 1000, memory };
}

ErrorOr<void> update_process_statistics(ProcessStatistics& statistics)
{
    auto now = ladybird_dross_clock();
    auto elapsed = now >= statistics.total_time_scheduled ? now - statistics.total_time_scheduled : 0;
    bool have_baseline = statistics.total_time_scheduled != 0;
    statistics.total_time_scheduled = now;
    bool sampled = false;
    for (auto& process : statistics.processes) {
        auto usage = read_usage(*process);
        if (!usage.has_value())
            continue;
        auto cpu_ns = usage->cpu_time_microseconds * 1000;
        process->cpu_percent = have_baseline && elapsed != 0 && process->time_spent_in_process != 0 && cpu_ns >= process->time_spent_in_process
            ? static_cast<double>(cpu_ns - process->time_spent_in_process) / elapsed * 100.0 : 0.0;
        process->time_spent_in_process = cpu_ns;
        process->memory_usage_bytes = usage->attributed_memory_bytes;
        sampled = true;
    }
    if (!sampled)
        return Error::from_errno(ENOTSUP);
    return {};
}

Optional<ProcessResourceUsage> process_resource_usage(ProcessInfo const& process)
{
    return read_usage(process);
}
}
