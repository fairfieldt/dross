/* Read-only XP reference probe for the official Transmeta CMSDrv mailbox. It uses no download IOCTL. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>

#define CMS_VERSION_IOCTL 0x9c406410u
#define CMS_RECOVERY_IOCTL 0x9c406414u

static const DWORD size_ioctls[5] = {
    0x9c406454u, 0x9c40645cu, 0x9c406458u, 0x9c406460u, 0x9c406464u,
};
static const DWORD read_ioctls[5] = {
    0x9c406440u, 0x9c406444u, 0x9c406448u, 0x9c40644cu, 0x9c406450u,
};
static const char *const output_paths[5] = {
    "C:\\dross\\cms-msr-0.bin", "C:\\dross\\cms-msr-1.bin", "C:\\dross\\cms-msr-2.bin",
    "C:\\dross\\cms-msr-3.bin", "C:\\dross\\cms-msr-4.bin",
};
static HANDLE report;

static DWORD length(const char *text)
{
    DWORD bytes = 0;
    while (text[bytes] != 0) {
        ++bytes;
    }
    return bytes;
}

static void write_text(HANDLE file, const char *text)
{
    DWORD written;
    WriteFile(file, text, length(text), &written, NULL);
}

static void write_decimal(HANDLE file, uint32_t value)
{
    char digits[10];
    DWORD count = 0, written;
    do {
        digits[count++] = (char)('0' + value % 10);
        value /= 10;
    } while (value != 0);
    while (count != 0) {
        char digit = digits[--count];
        WriteFile(file, &digit, 1, &written, NULL);
    }
}

static void write_hex(HANDLE file, uint32_t value)
{
    static const char digits[] = "0123456789abcdef";
    char out[8];
    DWORD i, written;
    for (i = 0; i < 8; ++i) {
        out[7 - i] = digits[value & 15];
        value >>= 4;
    }
    WriteFile(file, out, sizeof(out), &written, NULL);
}

static void key_prefix(unsigned index, const char *suffix)
{
    write_text(report, "region");
    write_decimal(report, index);
    write_text(report, suffix);
    write_text(report, "=");
}

static void key_decimal(unsigned index, const char *suffix, uint32_t value)
{
    key_prefix(index, suffix);
    write_decimal(report, value);
    write_text(report, "\r\n");
}

static void key_hex(unsigned index, const char *suffix, uint32_t value)
{
    key_prefix(index, suffix);
    write_hex(report, value);
    write_text(report, "\r\n");
}

static void error_value(const char *operation)
{
    DWORD error = GetLastError();
    write_text(report, operation);
    write_text(report, "_error=");
    write_decimal(report, error);
    write_text(report, "\r\n");
}

static int write_all(HANDLE file, const void *data, DWORD bytes)
{
    DWORD done = 0;
    return WriteFile(file, data, bytes, &done, NULL) && done == bytes;
}

static unsigned run(void)
{
    HANDLE device;
    unsigned index;
    unsigned failed = 0;
    DWORD returned = 0;
    uint32_t info[4];

    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    report = CreateFileA("C:\\dross\\cms-msr-report.txt", GENERIC_WRITE, 0, NULL, CREATE_NEW,
                         FILE_ATTRIBUTE_NORMAL, NULL);
    if (report == INVALID_HANDLE_VALUE) {
        write_text(GetStdHandle(STD_ERROR_HANDLE), "creating cms-msr-report.txt failed\r\n");
        return 2;
    }
    device = CreateFileA("\\\\.\\CMSDrv", GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING,
                         FILE_ATTRIBUTE_NORMAL, NULL);
    if (device == INVALID_HANDLE_VALUE) {
        error_value("open_device");
        CloseHandle(report);
        return 3;
    }

    for (index = 0; index < 4; ++index) {
        info[index] = 0;
    }
    if (DeviceIoControl(device, CMS_VERSION_IOCTL, NULL, 0, info, sizeof(info), &returned, NULL)) {
        write_text(report, "version_status="); write_decimal(report, info[0]); write_text(report, "\r\n");
        write_text(report, "version_ebx="); write_hex(report, info[1]); write_text(report, "\r\n");
        write_text(report, "version_edx="); write_hex(report, info[2]); write_text(report, "\r\n");
    } else {
        error_value("version_ioctl");
        failed = 1;
    }
    for (index = 0; index < 4; ++index) {
        info[index] = 0;
    }
    if (DeviceIoControl(device, CMS_RECOVERY_IOCTL, NULL, 0, info, sizeof(info), &returned, NULL)) {
        write_text(report, "recovery_status="); write_decimal(report, info[0]); write_text(report, "\r\n");
        write_text(report, "recovery_mode="); write_decimal(report, info[1] & 0xff); write_text(report, "\r\n");
    } else {
        error_value("recovery_ioctl");
        failed = 1;
    }

    for (index = 0; index < 5; ++index) {
        uint32_t size_result[2];
        unsigned char *buffer;
        uint32_t size, status, zero = 0, ff = 0, fnv = 0x811c9dc5u;
        DWORD i;
        HANDLE output;

        size_result[0] = 0;
        size_result[1] = 0;
        returned = 0;
        if (!DeviceIoControl(device, size_ioctls[index], NULL, 0, size_result,
                             sizeof(size_result), &returned, NULL)) {
            key_prefix(index, "_size_ioctl_error");
            write_decimal(report, GetLastError());
            write_text(report, "\r\n");
            failed = 1;
            continue;
        }
        status = size_result[0];
        size = size_result[1];
        key_decimal(index, "_size_status", status);
        key_decimal(index, "_bytes", size);
        if (status != 0 || size == 0) {
            continue;
        }
        if (size > (32u << 20)) {
            key_decimal(index, "_refused_larger_than_32MiB", size);
            failed = 1;
            continue;
        }
        buffer = (unsigned char *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size + 8);
        if (buffer == NULL) {
            key_decimal(index, "_allocation_error", size);
            failed = 1;
            continue;
        }
        returned = 0;
        if (!DeviceIoControl(device, read_ioctls[index], NULL, 0, buffer, size + 8,
                             &returned, NULL)) {
            key_prefix(index, "_read_ioctl_error");
            write_decimal(report, GetLastError());
            write_text(report, "\r\n");
            HeapFree(GetProcessHeap(), 0, buffer);
            failed = 1;
            continue;
        }
        status = *(uint32_t *)buffer;
        key_decimal(index, "_read_status", status);
        key_decimal(index, "_returned", returned);
        if (status != 0) {
            HeapFree(GetProcessHeap(), 0, buffer);
            failed = 1;
            continue;
        }
        for (i = 0; i < size; ++i) {
            unsigned char byte = buffer[4 + i];
            zero += byte == 0;
            ff += byte == 0xff;
            fnv = (fnv ^ byte) * 0x01000193u;
        }
        key_decimal(index, "_zero", zero);
        key_decimal(index, "_ff", ff);
        key_hex(index, "_fnv1a", fnv);
        output = CreateFileA(output_paths[index], GENERIC_WRITE, 0, NULL, CREATE_NEW,
                             FILE_ATTRIBUTE_NORMAL, NULL);
        if (output == INVALID_HANDLE_VALUE) {
            key_prefix(index, "_create_error");
            write_decimal(report, GetLastError());
            write_text(report, "\r\n");
            HeapFree(GetProcessHeap(), 0, buffer);
            failed = 1;
            continue;
        }
        if (!write_all(output, buffer + 4, size) || !FlushFileBuffers(output)) {
            key_prefix(index, "_write_error");
            write_decimal(report, GetLastError());
            write_text(report, "\r\n");
            failed = 1;
        }
        CloseHandle(output);
        HeapFree(GetProcessHeap(), 0, buffer);
    }

    FlushFileBuffers(report);
    CloseHandle(device);
    CloseHandle(report);
    return failed;
}

void mainCRTStartup(void)
{
    ExitProcess(run());
}
