#!/usr/bin/env python3
"""What a program meets when the disk fails under a mapped file, on a disposable image: reads of part of the disk fail
at the disk. In file data: that read gets EIO, a program touching the mapping there SIGBUS, and everything else goes on, and
init's reboot still unmounts the disk clean, with what wasn't synced on it. In metadata: the mount refuses everything after. And a full disk, which fails no read or
write at the disk: ENOSPC, and everything works again after room is made. usage: page-error-test.py OUT"""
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
failures = []
GUEST = r"""
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
static int full(void) {
    static char chunk[1 << 20];
    memset(chunk, 'f', sizeof chunk);
    int fd = open("/disk/fill", O_CREAT | O_WRONLY, 0644);
    long long total = 0;
    ssize_t r;
    int shorts = 0;
    errno = 0;
    while ((r = write(fd, chunk, sizeof chunk)) > 0) {
        total += r;
        shorts += r != sizeof chunk;
    }
    printf("PE large writes: %lld bytes, %d short, then %zd errno %d\n", total, shorts, r, errno);
    errno = 0;
    r = write(fd, chunk, 100);
    printf("PE a small write: %zd errno %d\n", r, errno);
    int hole = open("/disk/hole", O_CREAT | O_WRONLY, 0644);
    ftruncate(hole, 1 << 20);
    errno = 0;
    r = pwrite(hole, chunk, 64 << 10, 128 << 10);
    printf("PE large write into a hole: %zd errno %d\n", r, errno);
    errno = 0;
    r = pwrite(hole, chunk, 100, 512 << 10);
    printf("PE small write into a hole: %zd errno %d\n", r, errno);
    close(hole);
    close(fd);
    unlink("/disk/fill");
    fd = open("/disk/after", O_CREAT | O_WRONLY, 0644);
    errno = 0;
    r = write(fd, chunk, sizeof chunk);
    printf("PE after making room: %zd errno %d, fsync %d\n", r, errno, fsync(fd));
    return 0;
}
static int metadata(void) {
    DIR *d = opendir("/disk/meta");
    errno = 0;
    struct dirent *e = d ? readdir(d) : 0;
    int fd = open("/disk/meta/inside", O_RDONLY);
    printf("PE listing the bad directory: open %d errno %d\n", fd, errno);
    errno = 0;
    int w = open("/disk/after", O_CREAT | O_WRONLY, 0644);
    printf("PE create afterwards: %d errno %d\n", w, errno);
    return 0;
}
int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IOLBF, 0);
    if (argc > 1) return argv[1][0] == 'f' ? full() : metadata();
    int fd = open("/disk/big/model", O_RDONLY);
    struct stat st;
    fstat(fd, &st);
    volatile unsigned char *m = mmap(0, st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    printf("PE mapped %d\n", m != MAP_FAILED);
    printf("PE before the bad part: %d\n", m[1 << 20]);
    pid_t c = fork();
    if (c == 0) { printf("PE child read %d\n", m[(32 << 20) + 5]); _exit(0); }
    int status = 0;
    waitpid(c, &status, 0);
    printf("PE child: exited %d code %d signaled %d signal %d\n", WIFEXITED(status), WEXITSTATUS(status), WIFSIGNALED(status), WTERMSIG(status));
    char buf[16];
    errno = 0;
    ssize_t r = pread(fd, buf, sizeof buf, (32ll << 20) + 7);
    printf("PE read of the bad part: %zd errno %d\n", r, errno);
    errno = 0;
    r = pread(fd, buf, sizeof buf, (40ll << 20) + 7);
    printf("PE read beyond it: %zd errno %d\n", r, errno);
    printf("PE mapping beyond it: %d\n", m[(48 << 20) + 9]);
    int w = open("/disk/big/model", O_WRONLY);
    errno = 0;
    r = pwrite(w, "x", 1, (32ll << 20) + 3);
    printf("PE changing part of a bad block: %zd errno %d\n", r, errno);
    errno = 0;
    r = pwrite(w, "x", 1, (40ll << 20) + 3);
    printf("PE changing part of a good block: %zd errno %d\n", r, errno);
    close(w);
    errno = 0;
    int f = open("/disk/big/new", O_CREAT | O_WRONLY, 0644);
    r = f < 0 ? -1 : write(f, "written", 7);
    printf("PE create and write afterwards: fd %d wrote %zd errno %d, fsync %d\n", f >= 0, r, errno, f >= 0 ? fsync(f) : -1);
    struct stat s2;
    printf("PE stat of /tmp: %d\n", stat("/tmp", &s2));
    /* The last of what the program does, with no sync, and a reboot right after it. */
    int last = open("/disk/big/last-written", O_CREAT | O_WRONLY, 0644);
    write(last, "written", 7);
    close(last);
    last = open("/disk/big/last-mapped", O_CREAT | O_RDWR, 0644);
    ftruncate(last, 4096);
    char *stored = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, last, 0);
    memcpy(stored, "stored", 6);
    munmap(stored, 4096);
    close(last);
    return 0;
}
"""
def run(kind):
    work = Path(tempfile.mkdtemp(prefix='page-error-', dir='/tmp'))
    (work / 'tree/big').mkdir(parents=True)
    (work / 'tree/meta').mkdir()
    (work / 'tree/meta/inside').write_bytes(b'x')
    (work / 'tree/big/model').write_bytes(bytes(range(256)) * (1 << 12) * 64)  # 64 MiB
    image = work / 'disk.img'
    subprocess.run([sbin / 'mkfs.ext4', '-q', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0', '-d', work / 'tree', image, '256M'], check=True)
    # Where, from the filesystem: the disk fails only there.
    block = int(subprocess.run([sbin / 'debugfs', '-R', f'bmap /big/model {32 * 256}' if kind != 'metadata' else 'bmap /meta 0', image], capture_output=True, text=True).stdout.split()[-1])
    bad = (block * 4096, (block + (256 if kind == 'data' else 1)) * 4096)
    if kind == 'full':
        bad = (0, 0)
    (work / 'pagefault.c').write_text(GUEST)
    subprocess.run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O1', str(work / 'pagefault.c'), '-o', str(target / 'linux/pagefault')], check=True)
    conf = work / 'init.conf'
    conf.write_text(f'channel disk\nmount root /disk\nnative usbd @disk=block\nnative fsd @disk=block @root=service %writable=1\nsleep 1000\ncheck pagefault 0 {"" if kind == "data" else kind}\nreboot\n')
    subprocess.run([dross / 'build.sh'], cwd=dross, env=dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', INIT_CONF=str(conf)), check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    esp = work / 'esp'
    (esp / 'EFI/BOOT').mkdir(parents=True)
    (esp / 'modules').mkdir()
    shutil.copy(target / 'esp/EFI/BOOT/BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
    shutil.copy(target / 'esp/dross.elf', esp / 'dross.elf')
    for m in ['init', 'pcid', 'serviced', 'unixd', 'usbd', 'fsd', 'pagefault', 'init.conf']:
        shutil.copy(target / 'esp/modules' / m, esp / 'modules' / m)
    class Failing(nbddisk.Disk):
        def transmit(self, c):
            while True:
                magic, flags, op, handle, offset, length = nbddisk.struct.unpack('>IHHQQI', self.exact(c, 28))
                ok = nbddisk.struct.pack('>IIQ', nbddisk.SIMPLE_REPLY, 0, handle)
                if op == 0:
                    if offset < bad[1] and bad[0] < offset + length:
                        c.sendall(nbddisk.struct.pack('>IIQ', nbddisk.SIMPLE_REPLY, 5, handle))
                    else:
                        c.sendall(ok + self.read(offset, length))
                elif op == 1:
                    self.write(offset, self.exact(c, length))
                    c.sendall(ok)
                elif op == 3:
                    self.flush()
                    c.sendall(ok)
                elif op == 2:
                    return
    sock = str(work / 'nbd.sock')
    disk = Failing(str(image), sock)
    shutil.copy(fw[1], work / 'vars.fd')
    cmd = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic', '-smp', '2', '-m', '1G', '-device', 'intel-iommu,intremap=off', '-device', 'qemu-xhci,id=xhci',
           '-drive', f'if=pflash,format=raw,readonly=on,file={fw[0]}', '-drive', f'if=pflash,format=raw,file={work / "vars.fd"}', '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
           '-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', '-monitor', 'none']
    log = out / f'{kind}-console.log'
    with open(log, 'w') as f:
        try:
            code = subprocess.run(cmd, stdout=f, stderr=subprocess.STDOUT, timeout=240).returncode
        except subprocess.TimeoutExpired:
            code = 'hung'
    disk.close()
    text = log.read_text(errors='replace')
    print(f'== bad {kind}: QEMU exit {code}')
    lines = [l for l in text.splitlines() if any(w in l for w in ('PE ', 'loading a mapped', 'unmounted'))]
    for line in lines:
        print(line[line.index(']') + 2:][:110])
    def want(what, ok):
        print(('ok  ' if ok else 'FAIL'), what)
        if not ok:
            failures.append(f'{kind}: {what}')
    joined = '\n'.join(lines)
    header = subprocess.run([sbin / 'dumpe2fs', '-h', image], capture_output=True, text=True).stdout
    if kind == 'data':
        want('the program touching it dies with SIGBUS', 'signaled 1 signal 7' in joined)
        want('reading it gets EIO', 'read of the bad part: -1 errno 5' in joined)
        want('reading elsewhere works', 'read beyond it: 16 errno 0' in joined)
        want('mapping elsewhere works', 'mapping beyond it:' in joined)
        want('changing part of the bad block gets EIO', 'part of a bad block: -1 errno 5' in joined)
        want('changing part of a good block works', 'part of a good block: 1 errno 0' in joined)
        want('creating, writing and fsync work', 'fd 1 wrote 7 errno 0, fsync 0' in joined)
        want('it unmounts', '/disk unmounted' in joined)
        want('it is marked clean', 'Filesystem state:         clean' in header and 'needs_recovery' not in header)
        r = subprocess.run([sbin / 'e2fsck', '-fn', image], capture_output=True, text=True)
        want('e2fsck is clean', r.returncode == 0)
        def contents(name):
            return subprocess.run([sbin / 'debugfs', '-R', f'cat /big/{name}', image], capture_output=True).stdout
        want('what was written just before the reboot, with no sync, is on the disk', contents('last-written') == b'written')
        want('what was stored just before the reboot, with no sync, is on the disk', contents('last-mapped')[:6] == b'stored')
    elif kind == 'full':
        want('large writes end in ENOSPC', re.search(r'large writes: [1-9]\d* bytes, \d+ short, then -1 errno 28', joined))
        want('a small write gets ENOSPC', 'a small write: -1 errno 28' in joined)
        want('a large write into a hole gets ENOSPC', 'large write into a hole: -1 errno 28' in joined)
        want('a small write into a hole gets ENOSPC', 'small write into a hole: -1 errno 28' in joined)
        want('writing works after making room', 'after making room: 1048576 errno 0, fsync 0' in joined)
        want('it unmounts', '/disk unmounted' in joined)
        want('it is marked clean', 'Filesystem state:         clean' in header and 'needs_recovery' not in header)
        r = subprocess.run([sbin / 'e2fsck', '-fn', image], capture_output=True, text=True)
        want('e2fsck is clean', r.returncode == 0)
    else:
        want('reading it fails', 'errno 5' in joined)
        want('creating afterwards is refused: the mount has latched', 'create afterwards: -1 errno 5' in joined)
        r = subprocess.run([sbin / 'e2fsck', '-E', 'journal_only', '-y', image], capture_output=True, text=True)
        r = subprocess.run([sbin / 'e2fsck', '-fn', image], capture_output=True, text=True)
        want('e2fsck after replay is clean', r.returncode == 0)
    shutil.rmtree(work, ignore_errors=True)
run('data')
run('metadata')
run('full')
print('failures:', len(failures))
sys.exit(1 if failures else 0)
