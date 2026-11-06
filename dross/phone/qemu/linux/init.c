/*
 * First process for the Linux cross-check. Reaching it means the kernel got through
 * its drivers on sdm845-lite. It writes to both consoles, reads a line from the UART,
 * dumps what cross_check.py wants as evidence, then powers off by PSCI.
 * Built with the kernel's nolibc: see build-kernel.sh.
 */
static int say(const char *path, const char *text)
{
    int fd = open(path, O_WRONLY | O_NOCTTY, 0);

    if (fd < 0) {
        return fd;
    }
    write(fd, text, strlen(text));
    close(fd);
    return 0;
}

static void dump(const char *title, const char *path)
{
    static char buf[4096];
    int out = open("/dev/console", O_WRONLY | O_NOCTTY, 0);
    int in = open(path, O_RDONLY, 0);
    int n;

    write(out, "SDM845-LITE-DUMP ", 17);
    write(out, title, strlen(title));
    write(out, "\n", 1);
    while (in >= 0 && (n = read(in, buf, sizeof(buf))) > 0) {
        write(out, buf, n);
    }
    write(out, "SDM845-LITE-DUMP end\n", 21);
    close(in);
    close(out);
}

int main(void)
{
    static char line[128];
    int fd;
    int n;

    mkdir("/dev", 0755);
    mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
    mkdir("/proc", 0755);
    mount("proc", "/proc", "proc", 0, NULL);
    mkdir("/sys", 0755);
    mount("sysfs", "/sys", "sysfs", 0, NULL);
    mount("debugfs", "/sys/kernel/debug", "debugfs", 0, NULL);
    say("/dev/console", "SDM845-LITE-INIT: userspace reached\n");
    say("/dev/tty0", "\n\n  sdm845-lite: Linux reached userspace on the\n"
                     "  simple-framebuffer console.\n\n");

    /* Through the driver's interrupt-driven paths, not its polled console. */
    say("/dev/ttyMSM0", "SDM845-LITE-INIT: send a line\n");
    fd = open("/dev/ttyMSM0", O_RDONLY | O_NOCTTY, 0);
    n = fd >= 0 ? read(fd, line, sizeof(line) - 1) : -1;
    close(fd);
    if (n > 0) {
        line[n] = 0;
        say("/dev/console", "SDM845-LITE-INIT: received: ");
        say("/dev/console", line);
    } else {
        say("/dev/console", "SDM845-LITE-INIT: read failed\n");
    }

    dump("interrupts", "/proc/interrupts");
    dump("deferred", "/sys/kernel/debug/devices_deferred");
    dump("cpus", "/sys/devices/system/cpu/online");
    dump("clocks", "/sys/kernel/debug/clk/clk_summary");
    say("/dev/console", "SDM845-LITE-INIT: powering off\n");
    reboot(LINUX_REBOOT_CMD_POWER_OFF);
    return 0;
}
