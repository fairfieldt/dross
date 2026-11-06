/*
 * First process for the Linux cross-check. Reaching it means the kernel got through
 * its drivers on sdm845-lite. It says so on both consoles, then powers off by PSCI.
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

int main(void)
{
    mkdir("/dev", 0755);
    mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
    mkdir("/proc", 0755);
    mount("proc", "/proc", "proc", 0, NULL);
    say("/dev/console", "SDM845-LITE-INIT: userspace reached\n");
    say("/dev/tty0", "\n\n  sdm845-lite: Linux reached userspace on the\n"
                     "  simple-framebuffer console.\n\n");
    sleep(2);
    say("/dev/console", "SDM845-LITE-INIT: powering off\n");
    reboot(LINUX_REBOOT_CMD_POWER_OFF);
    return 0;
}
