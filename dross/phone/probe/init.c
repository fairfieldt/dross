/* RAM-only Linux inventory, using the handset's stock kernel. No storage writes.
 * The separate timer requests bootloader even if collection or USB setup blocks.
 * Build and protocol evidence: results/oneplus-6/boot-20261111/.
 */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/loop.h>
#include <linux/reboot.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/klog.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef PROBE_SECONDS
#define PROBE_SECONDS 60
#endif

static void bootloader(void) {
    fprintf(stderr, "probe: reboot bootloader\n");
    fflush(stderr);
    syscall(SYS_reboot, LINUX_REBOOT_MAGIC1, LINUX_REBOOT_MAGIC2,
            LINUX_REBOOT_CMD_RESTART2, "bootloader");
    perror("probe: reboot failed");
    for (;;) sleep(1);
}

static void directory(const char *p) {
    if (mkdir(p, 0755) && errno != EEXIST) perror(p);
}

static int put(const char *p, const char *s) {
    int f = open(p, O_WRONLY | O_CLOEXEC);
    if (f < 0) { perror(p); return -1; }
    size_t n = strlen(s);
    int ok = write(f, s, n) == (ssize_t)n;
    if (!ok) perror(p);
    close(f);
    return ok ? 0 : -1;
}

static void copy(const char *src, const char *dst) {
    int in = open(src, O_RDONLY | O_CLOEXEC);
    if (in < 0) { perror(src); return; }
    int out = open(dst, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (out < 0) { perror(dst); close(in); return; }
    char b[65536]; ssize_t n;
    while ((n = read(in, b, sizeof(b))) > 0) {
        ssize_t done = 0;
        while (done < n) {
            ssize_t w = write(out, b + done, n - done);
            if (w <= 0) { perror(dst); goto end; }
            done += w;
        }
    }
    if (n < 0) perror(src);
end:
    close(out); close(in);
}

static int read_text(const char *p, char *b, size_t size) {
    int f = open(p, O_RDONLY | O_CLOEXEC);
    if (f < 0) return -1;
    ssize_t n = read(f, b, size - 1);
    close(f);
    if (n < 0) return -1;
    b[n] = 0;
    return 0;
}

static void block_nodes(void) {
    DIR *d = opendir("/sys/class/block");
    if (!d) { perror("block sysfs"); return; }
    struct dirent *e;
    while ((e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        char p[512], b[4096]; unsigned major_id, minor_id;
        snprintf(p, sizeof(p), "/sys/class/block/%s/dev", e->d_name);
        if (read_text(p, b, sizeof(b)) || sscanf(b, "%u:%u", &major_id, &minor_id) != 2) continue;
        snprintf(p, sizeof(p), "/dev/%s", e->d_name);
        if (mknod(p, S_IFBLK | 0600, makedev(major_id, minor_id)) && errno != EEXIST) perror(p);
    }
    closedir(d);
}

/* Only factory calibration and immutable boot firmware; never open a LUN whole. */
static void partitions(void) {
    static const char *names[] = {"persist", "modemst1", "modemst2", "abl_a", "abl_b", "xbl_a", "xbl_b", "dtbo_a", "dtbo_b", "misc"};
    static const char *files[] = {"PERSIST.IMG", "MODEMST1.IMG", "MODEMST2.IMG", "ABL_A.IMG", "ABL_B.IMG", "XBL_A.IMG", "XBL_B.IMG", "DTBO_A.IMG", "DTBO_B.IMG", "MISC.IMG"};
    DIR *d = opendir("/sys/class/block");
    if (!d) return;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (e->d_name[0] == '.') continue;
        char p[512], b[4096];
        snprintf(p, sizeof(p), "/sys/class/block/%s/uevent", e->d_name);
        if (read_text(p, b, sizeof(b))) continue;
        for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
            char needle[64]; snprintf(needle, sizeof(needle), "PARTNAME=%s\n", names[i]);
            if (!strstr(b, needle)) continue;
            char out[128]; snprintf(out, sizeof(out), "/out/%s", files[i]);
            snprintf(p, sizeof(p), "/dev/%s", e->d_name);
            copy(p, out);
        }
    }
    closedir(d);
}

static int collect(void) {
    block_nodes();
    mknod("/dev/loop0", S_IFBLK | 0600, makedev(7, 0));
    int backing = open("/probe.fat", O_RDWR | O_CLOEXEC);
    int loop = open("/dev/loop0", O_RDWR | O_CLOEXEC);
    if (backing < 0 || loop < 0 || ioctl(loop, LOOP_SET_FD, backing)) { perror("loop setup"); return -1; }
    if (mount("/dev/loop0", "/out", "vfat", 0, "")) { perror("mount FAT"); return -1; }
    FILE *marker = fopen("/out/PROBE.TXT", "w");
    if (marker) { fprintf(marker, "Dross OnePlus 6 RAM-only probe\nPID=%d\nTimeout=%d seconds; reboot target=bootloader\n", getpid(), PROBE_SECONDS); fclose(marker); }
    copy("/sys/firmware/fdt", "/out/FDT.DTB");
    copy("/proc/iomem", "/out/IOMEM.TXT");
    copy("/proc/cpuinfo", "/out/CPUINFO.TXT");
    copy("/proc/cmdline", "/out/CMDLINE.TXT");
    copy("/proc/version", "/out/VERSION.TXT");
    copy("/proc/meminfo", "/out/MEMINFO.TXT");
    partitions();
    char *log = malloc(1 << 20);
    if (log) {
        int n = klogctl(3, log, 1 << 20);
        if (n > 0) { FILE *f = fopen("/out/DMESG.TXT", "w"); if (f) { fwrite(log, 1, n, f); fclose(f); } }
        free(log);
    }
    sync();
    if (umount("/out")) { perror("unmount FAT"); return -1; }
    ioctl(loop, LOOP_CLR_FD, 0); close(loop); close(backing);
    fprintf(stderr, "probe: inventory complete\n");
    return 0;
}

static int usb_disk(void) {
    /* Same peripheral-mode sysfs control used by this device's recovery. */
    put("/sys/class/udc/a600000.dwc3/device/../mode", "peripheral");
    if (mount("none", "/config", "configfs", 0, "")) { perror("configfs"); return -1; }
    const char *g = "/config/usb_gadget/probe";
    directory(g);
    if (chdir(g)) return -1;
    put("idVendor", "0x1d6b"); put("idProduct", "0x0104");
    directory("strings/0x409");
    put("strings/0x409/serialnumber", "3563e30d");
    put("strings/0x409/manufacturer", "Dross");
    put("strings/0x409/product", "Dross probe");
    directory("configs/c.1"); put("configs/c.1/MaxPower", "250");
    directory("functions/mass_storage.0");
    put("functions/mass_storage.0/stall", "0");
    put("functions/mass_storage.0/lun.0/ro", "1");
    put("functions/mass_storage.0/lun.0/removable", "1");
    if (put("functions/mass_storage.0/lun.0/file", "/probe.fat")) return -1;
    /* Configfs resolves the source from cwd when creating a link. */
    if (symlink("/config/usb_gadget/probe/functions/mass_storage.0", "configs/c.1/f1")) { perror("USB function link"); return -1; }
    if (put("UDC", "a600000.dwc3")) return -1;
    fprintf(stderr, "probe: read-only USB disk ready\n");
    return 0;
}

int main(void) {
    if (getpid() != 1) { fputs("probe must be PID 1\n", stderr); return 2; }
    pid_t timer = fork();
    if (timer == 0) { sleep(PROBE_SECONDS); bootloader(); }
    if (timer < 0) bootloader();
    fprintf(stderr, "probe: PID 1, independent %d-second reboot timer started\n", PROBE_SECONDS);
#ifdef PROBE_TEST_HANG
    for (;;) pause();
#endif
    directory("/proc"); directory("/sys"); directory("/dev"); directory("/config"); directory("/out");
    mount("proc", "/proc", "proc", 0, "");
    mount("sysfs", "/sys", "sysfs", 0, "");
    mount("tmpfs", "/dev", "tmpfs", 0, "mode=0755");
    mknod("/dev/null", S_IFCHR | 0666, makedev(1, 3));
    mknod("/dev/console", S_IFCHR | 0600, makedev(5, 1));
    /* Block-device discovery can lag init; the independent timer remains active. */
    sleep(3);
    if (collect() == 0) usb_disk();
    for (;;) { int status; if (waitpid(-1, &status, 0) < 0) pause(); }
}
