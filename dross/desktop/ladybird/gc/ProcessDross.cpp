#include <LibCore/Process.h>
#include <AK/NumericLimits.h>
#include <LibCore/native.h>
#include <unistd.h>

extern "C" int ladybird_child_stop(uint64_t) __attribute__((weak));
extern "C" int ladybird_child_terminate(uint64_t, int) __attribute__((weak));
extern "C" int ladybird_child_wait(uint64_t, uint64_t, int64_t*) __attribute__((weak));
extern "C" char* program_invocation_name;

namespace Core {
ErrorOr<Process> Process::adopt_native_child(u64 token)
{
    if (token < 2 || token > static_cast<u64>(NumericLimits<pid_t>::max()))
        return Error::from_errno(EOVERFLOW);
    // Native child tokens are capabilities in the browser's private registry.
    // Negative IDs cannot alias the browser's positive kernel process identity.
    return Process { -static_cast<pid_t>(token) };
}

Process::Process(Process&& other)
    : m_pid(exchange(other.m_pid, 0))
{
}

Process& Process::operator=(Process&& other)
{
    if (this != &other) {
        if (m_pid < -1 && ladybird_child_stop)
            (void)ladybird_child_stop(static_cast<u64>(-static_cast<i64>(m_pid)));
        m_pid = exchange(other.m_pid, 0);
    }
    return *this;
}

Process::~Process()
{
    if (m_pid < -1 && ladybird_child_stop)
        (void)ladybird_child_stop(static_cast<u64>(-static_cast<i64>(m_pid)));
}

pid_t Process::pid() const { return m_pid; }

ErrorOr<int> Process::wait_for_termination() const
{
    if (m_pid >= -1 || !ladybird_child_wait)
        return Error::from_errno(ECHILD);
    i64 status = 0;
    auto result = ladybird_child_wait(static_cast<u64>(-static_cast<i64>(m_pid)), NumericLimits<u64>::max(), &status);
    if (result < 0)
        return Error::from_errno(-result);
    if (status < NumericLimits<int>::min() || status > NumericLimits<int>::max())
        return Error::from_errno(EOVERFLOW);
    return static_cast<int>(status);
}

ErrorOr<void> Process::terminate_process(pid_t pid, TerminationMode mode)
{
    if (pid >= -1 || !ladybird_child_terminate)
        return Error::from_errno(ESRCH);
    // Graceful shutdown is sent over each service's control IPC. A native
    // process has no Unix signal handler; this API requests kernel termination.
    auto result = ladybird_child_terminate(static_cast<u64>(-static_cast<i64>(pid)), mode == TerminationMode::Forceful ? 137 : 143);
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}

ErrorOr<String> Process::get_name()
{
    return String::from_utf8(StringView { program_invocation_name, strlen(program_invocation_name) });
}

ErrorOr<bool> Process::is_being_debugged() { return Error::from_errno(ENOTSUP); }
void Process::wait_for_debugger_and_break() { warnln("Native debugger attachment is unavailable"); }

ErrorOr<Process> Process::spawn(ProcessSpawnOptions const&)
{
    // Native programs are explicitly granted ELF Memory objects, never ambient
    // paths. WebView's native launcher supplies that image and control channel.
    return Error::from_errno(ENOTSUP);
}
ErrorOr<Process> Process::spawn(StringView path, ReadonlySpan<ByteString> arguments)
{
    return spawn({ .executable = path, .arguments = arguments });
}
ErrorOr<Process> Process::spawn(StringView path, ReadonlySpan<StringView> arguments)
{
    Vector<ByteString> strings;
    for (auto argument : arguments)
        strings.append(argument);
    return spawn(path, strings);
}

void Process::terminate_immediately(int status)
{
    // Native _exit closes this process and its capabilities without unwinding.
    _exit(status);
    VERIFY_NOT_REACHED();
}
} // namespace Core
