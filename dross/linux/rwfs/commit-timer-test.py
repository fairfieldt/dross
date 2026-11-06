#!/usr/bin/env python3
"""What wasn't synced reaches the disk within 5 s, and whether or not the file system is busy. A guest writes without ever
syncing, and the power goes with everything unflushed lost. usage: commit-timer-test.py OUT"""
import importlib.util, os, re, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path
here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(here))
spec = importlib.util.spec_from_file_location('crash_test', here / 'crash-test.py')
ct = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ct)
import nbddisk
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
target = dross / 'target'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
fw = ct.firmware()
GUEST = r"""
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
int main(void) {
    setvbuf(stdout, 0, _IOLBF, 0);
    static char chunk[4096];
    memset(chunk, 'x', sizeof chunk);
    /* Quiet: one write, and nothing after it. */
    int quiet = open("/disk/quiet", O_CREAT | O_WRONLY, 0644);
    write(quiet, chunk, sizeof chunk);
    printf("CT quiet written\n");
    sleep(8);
    printf("CT quiet waited\n");
    /* Busy: never a moment's rest. */
    int busy = open("/disk/busy", O_CREAT | O_WRONLY, 0644);
    double start = now(), marked = 0;
    long long total = 0;
    while (now() - start < 8) {
        total += write(busy, chunk, sizeof chunk);
        if (!marked && now() - start >= 1) {
            marked = 1;
            printf("CT busy %lld at 1 s\n", total);
        }
    }
    printf("CT busy waited\n");
    sleep(1000);
    return 0;
}
"""
work = Path(tempfile.mkdtemp(prefix='commit-timer-', dir='/tmp'))
image = work / 'disk.img'
subprocess.run([sbin / 'mkfs.ext4', '-q', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0', image, '256M'], check=True)
(work / 'guest.c').write_text(GUEST)
subprocess.run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O1', str(work / 'guest.c'), '-o', str(target / 'linux/committimer')], check=True)
conf = work / 'init.conf'
conf.write_text('channel disk\nmount root /disk\nnative usbd @disk=block\nnative fsd @disk=block @root=service %writable=1\nsleep 1000\ncheck committimer 0\nreboot\n')
subprocess.run([dross / 'build.sh'], cwd=dross, env=dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', INIT_CONF=str(conf)), check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
esp = work / 'esp'
(esp / 'EFI/BOOT').mkdir(parents=True)
(esp / 'modules').mkdir()
shutil.copy(target / 'esp/EFI/BOOT/BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
shutil.copy(target / 'esp/dross.elf', esp / 'dross.elf')
for m in ['init', 'pcid', 'serviced', 'unixd', 'usbd', 'fsd', 'committimer', 'init.conf']:
    shutil.copy(target / 'esp/modules' / m, esp / 'modules' / m)
failures = []
def want(what, ok):
    print('ok  ' if ok else 'FAIL', what, flush=True)
    if not ok:
        failures.append(what)
def inspect(name):
    """After replay, on a copy: the size of a file, or None."""
    copy = work / 'copy.img'
    ct.clone(image, copy)
    problem = ct.fsck(copy)
    want(f'e2fsck is clean after the power goes: {name}', not problem)
    r = subprocess.run([sbin / 'debugfs', '-R', f'stat /{name}', copy], capture_output=True, text=True)
    copy.unlink()
    m = re.search(r'Size:\s*(\d+)', r.stdout)
    return int(m.group(1)) if m else None
def boot_until(mark):
    """Boots, and cuts the power at the line. Returns what the guest said."""
    sock = str(work / 'nbd.sock')
    disk = nbddisk.Disk(str(image), sock)
    shutil.copy(fw[1], work / 'vars.fd')
    cmd = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic', '-smp', '2', '-m', '1G', '-device', 'intel-iommu,intremap=off', '-device', 'qemu-xhci,id=xhci',
           '-drive', f'if=pflash,format=raw,readonly=on,file={fw[0]}', '-drive', f'if=pflash,format=raw,file={work / "vars.fd"}', '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
           '-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', '-monitor', 'none']
    qemu = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True, errors='replace')
    said, seen = [], threading.Event()
    def reader():
        with open(out / 'console.log', 'a') as log:
            for line in qemu.stdout:
                log.write(line)
                if 'CT ' in line:
                    said.append(line[line.index('CT '):].strip())
                    if mark in line:
                        seen.set()
    t = threading.Thread(target=reader, daemon=True)
    t.start()
    arrived = seen.wait(120)
    qemu.kill()
    qemu.wait()
    t.join(timeout=5)
    disk.crash(lambda pending: [])
    disk.close()
    return arrived, said
arrived, said = boot_until('quiet waited')
want('the quiet part ran', arrived)
want('a write followed by quiet is on the disk 8 s later', inspect('quiet') == 4096)
arrived, said = boot_until('busy waited')
want('the busy part ran', arrived)
marks = [int(s.split()[2]) for s in said if s.startswith('CT busy') and 'at 1 s' in s]
size = inspect('busy')
print('wrote', marks, 'in the first second; on the disk after 8 s:', size, flush=True)
want('what a busy writer wrote in its first second is on the disk 8 s later', marks and size is not None and size >= marks[0])
shutil.rmtree(work, ignore_errors=True)
print('failures:', len(failures))
sys.exit(1 if failures else 0)
