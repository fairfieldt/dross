#!/usr/bin/env python3
"""What a program meets when the disk fails under a mapped file, on a disposable image: reads of part of the disk fail
at the disk, a program touches the mapping there, and the rest of the machine goes on as the mount allows. usage: page-error-test.py OUT"""
import importlib.util, os, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path
here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(here))
spec = importlib.util.spec_from_file_location('crash_test', here / 'crash-test.py')
ct = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ct)
import nbddisk
out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
work = Path(tempfile.mkdtemp(prefix='page-error-', dir='/tmp'))
target = dross / 'target'
tree = work / 'tree/big'
tree.mkdir(parents=True)
(tree / 'model').write_bytes(bytes(range(256)) * (1 << 12) * 64)  # 64 MiB
image = work / 'disk.img'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin')
subprocess.run([sbin / 'mkfs.ext4', '-q', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0', '-d', work / 'tree', image, '256M'], check=True)
# Where the file's 32nd MiB lies, from the filesystem: the disk fails only there.
dump = subprocess.run([sbin / 'debugfs', '-R', f'bmap /big/model {32 * 256}', image], capture_output=True, text=True).stdout.split()
block = int(dump[-1])
bad = (block * 4096, (block + 256) * 4096)
print('failing bytes', bad, flush=True)
source = work / 'pagefault.c'
source.write_text(r'''
#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
#include <string.h>
#include <errno.h>
int main(void) {
    setvbuf(stdout, 0, _IOLBF, 0);
    int fd = open("/disk/big/model", O_RDONLY);
    struct stat st;
    fstat(fd, &st);
    volatile unsigned char *m = mmap(0, st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    printf("PE mapped %d\n", m != MAP_FAILED);
    printf("PE before the bad part: %d\n", m[1 << 20]);
    pid_t c = fork();
    if (c == 0) { printf("PE child touching the bad part\n"); printf("PE child read %d\n", m[(32 << 20) + 5]); _exit(0); }
    int status = 0;
    waitpid(c, &status, 0);
    printf("PE child: exited %d code %d signaled %d signal %d\n", WIFEXITED(status), WEXITSTATUS(status), WIFSIGNALED(status), WTERMSIG(status));
    errno = 0;
    char buf[16];
    ssize_t r = pread(fd, buf, sizeof buf, (40ll << 20) + 7);
    printf("PE read beyond it: %zd errno %d\n", r, errno);
    errno = 0;
    int f = open("/disk/big/new", O_CREAT | O_WRONLY, 0644);
    printf("PE create afterwards: %d errno %d\n", f, errno);
    struct stat s2;
    printf("PE stat of /tmp: %d\n", stat("/tmp", &s2));
    printf("PE parent still running\n");
    return 0;
}
''')
subprocess.run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O1', str(source), '-o', str(target / 'linux/pagefault')], check=True)
conf = work / 'init.conf'
conf.write_text('channel disk\nmount root /disk\nnative usbd @disk=block\nnative fsd @disk=block @root=service %writable=1\nsleep 1000\ncheck pagefault 0\nreboot\n')
subprocess.run([dross / 'build.sh'], cwd=dross, env=dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', INIT_CONF=str(conf)), check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
esp = work / 'esp'
(esp / 'EFI/BOOT').mkdir(parents=True)
(esp / 'modules').mkdir()
shutil.copy(target / 'esp/EFI/BOOT/BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
shutil.copy(target / 'esp/dross.elf', esp / 'dross.elf')
for m in ['init', 'pcid', 'usbd', 'fsd', 'pagefault', 'init.conf']:
    shutil.copy(target / 'esp/modules' / m, esp / 'modules' / m)
class Failing(nbddisk.Disk):
    def transmit(self, c):
        while True:
            magic, flags, kind, handle, offset, length = nbddisk.struct.unpack('>IHHQQI', self.exact(c, 28))
            ok = nbddisk.struct.pack('>IIQ', nbddisk.SIMPLE_REPLY, 0, handle)
            if kind == 0:
                if offset < bad[1] and bad[0] < offset + length:
                    c.sendall(nbddisk.struct.pack('>IIQ', nbddisk.SIMPLE_REPLY, 5, handle))
                else:
                    c.sendall(ok + self.read(offset, length))
            elif kind == 1:
                self.write(offset, self.exact(c, length))
                c.sendall(ok)
            elif kind == 3:
                self.flush()
                c.sendall(ok)
            elif kind == 2:
                return
sock = str(work / 'nbd.sock')
disk = Failing(str(image), sock)
fw = ct.firmware()
shutil.copy(fw[1], work / 'vars.fd')
cmd = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', 'tcg,thread=multi', '-cpu', 'IvyBridge,+x2apic', '-smp', '2', '-m', '1G', '-device', 'intel-iommu,intremap=off', '-device', 'qemu-xhci,id=xhci',
       '-drive', f'if=pflash,format=raw,readonly=on,file={fw[0]}', '-drive', f'if=pflash,format=raw,file={work / "vars.fd"}', '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
       '-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', '-monitor', 'none']
log = out / 'console.log'
with open(log, 'w') as f:
    try:
        code = subprocess.run(cmd, stdout=f, stderr=subprocess.STDOUT, timeout=240).returncode
    except subprocess.TimeoutExpired:
        code = 'hung'
disk.close()
print('QEMU exit', code)
for line in log.read_text(errors='replace').splitlines():
    if any(w in line for w in ('PE ', 'page fault', 'loading a mapped', 'usbd: ', 'unmounted')) and 'selftest' not in line and 'input ready' not in line:
        print(line[:130])
shutil.rmtree(work, ignore_errors=True)
