// Dross platform utilities for the statically linked ANGLE backend.
#include "common/system_utils.h"
#include "gpu_info_util/SystemInfo.h"
#include <cerrno>
#include <cstdlib>
#include <ctime>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

namespace angle
{
// No machine-wide PCI enumeration is delegated. ANGLE's original GL backend
// falls back to the current context's vendor, renderer and device strings.
bool GetSystemInfo(SystemInfo *) { return false; }
std::string GetExecutablePath() { return {}; }
std::string GetExecutableDirectory() { return {}; }
std::string GetModuleDirectory() { return {}; }
const char *GetSharedLibraryExtension() { return ""; }
const char *GetExecutableExtension() { return ""; }
char GetPathSeparator() { return '/'; }
const char *GetPathSeparatorForEnvironmentVar() { return ":"; }
std::string GetRootDirectory() { return "/"; }
void MakeForwardSlashThePathSeparator(std::string &) {}
Optional<std::string> GetCWD()
{
    char path[4096];
    return getcwd(path, sizeof(path)) ? Optional<std::string>(std::string(path)) : Optional<std::string>::Invalid();
}
bool SetCWD(const char *path) { return chdir(path) == 0; }
bool SetEnvironmentVar(const char *name, const char *value) { return setenv(name, value, 1) == 0; }
bool UnsetEnvironmentVar(const char *name) { return unsetenv(name) == 0; }
std::string GetEnvironmentVar(const char *name)
{
    auto *value = getenv(name);
    return value ? value : "";
}
bool IsDirectory(const char *path)
{
    struct stat info;
    return stat(path, &info) == 0 && S_ISDIR(info.st_mode);
}
bool CreateDirectories(const std::string &path)
{
    if (path.empty()) return false;
    for (size_t at = 1; at <= path.size(); ++at)
    {
        if (at != path.size() && path[at] != '/') continue;
        auto component = path.substr(0, at);
        if (mkdir(component.c_str(), 0700) && (errno != EEXIST || !IsDirectory(component.c_str())))
            return false;
    }
    return true;
}
// No scratch directory or executable/library authority is delegated to ANGLE.
// Its ordinary program/shader caches remain upstream in-memory caches.
Optional<std::string> GetTempDirectory() { return Optional<std::string>::Invalid(); }
Optional<std::string> CreateTemporaryFileInDirectory(const std::string &) { return Optional<std::string>::Invalid(); }
Optional<std::string> CreateTemporaryFileInDirectoryWithExtension(const std::string &, const std::string &)
{
    return Optional<std::string>::Invalid();
}
bool RunApp(const std::vector<const char *> &, std::string *, std::string *, int *) { return false; }
void *OpenSystemLibraryWithExtensionAndGetError(const char *, SearchType, std::string *error)
{
    if (error) *error = "Native ANGLE is statically linked.";
    return nullptr;
}
void *GetLibrarySymbol(void *, const char *) { return nullptr; }
std::string GetLibraryPath(void *) { return {}; }
void CloseSystemLibrary(void *) {}
double GetCurrentSystemTime()
{
    timespec value {};
    if (clock_gettime(CLOCK_MONOTONIC, &value)) return 0;
    return value.tv_sec + value.tv_nsec * 1e-9;
}
double GetCurrentProcessCpuTime()
{
    timespec value {};
    if (clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &value)) return 0;
    return value.tv_sec + value.tv_nsec * 1e-9;
}
bool IsDebuggerAttached() { return false; }
void BreakDebugger() { __builtin_trap(); }
uint64_t GetProcessMemoryUsageKB() { return 0; } // No ambient process-statistics capability.
size_t GetPageSize() { return 4096; }
bool ProtectMemory(uintptr_t start, size_t size) { return mprotect(reinterpret_cast<void *>(start), size, PROT_READ) == 0; }
bool UnprotectMemory(uintptr_t start, size_t size) { return mprotect(reinterpret_cast<void *>(start), size, PROT_READ | PROT_WRITE) == 0; }
PageFaultHandler *CreatePageFaultHandler(PageFaultCallback) { return nullptr; }
// Native thread creation has no mutable OS thread-name operation.
void SetCurrentThreadName(const char *) {}
}
