#!/usr/bin/env python3
"""Real SQLite on a root on disk, on disposable images: two writers at once in rollback and WAL modes, then power cuts during
commits on a disk with a volatile write cache. Every commit SQLite reported must be there afterwards, the database must
pass its integrity check, and e2fsck must find nothing. usage: sqlite-test.py OUT SQLITE3 [--cuts N]"""
import argparse, importlib.util, os, random, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path
here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(here))
spec = importlib.util.spec_from_file_location('crash_test', here / 'crash-test.py')
ct = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ct)
import nbddisk
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
ap = argparse.ArgumentParser()
ap.add_argument('out')
ap.add_argument('sqlite3')
ap.add_argument('--cuts', type=int, default=12)
ap.add_argument('--smp', type=int, default=4)
args = ap.parse_args()
out = Path(args.out)
out.mkdir(parents=True, exist_ok=True)
work = Path(tempfile.mkdtemp(prefix='sqlite-test-', dir='/tmp'))
target = dross / 'target'
image = work / 'root.img'
extra = work / 'extra/usr/bin'
extra.mkdir(parents=True)
shutil.copy(args.sqlite3, extra / 'sqlite3')
subprocess.run([sys.executable, dross / 'linux/mkroot.py', image, '1024', target / 'linux/rootfs.tar', here / 'sqlitetree', work / 'extra'], check=True, stdout=subprocess.DEVNULL)
firmware = ct.firmware()
conf = work / 'init.conf'
conf.write_text('check-timeout 3000000\nchannel disk\nchannel rootup\nnative usbd @disk=block\nnative fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=$boot-epoch\nroot rootfs rootup 60000\n')
subprocess.run([dross / 'build.sh'], cwd=dross, env=dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', INIT_CONF=str(conf)), check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
esp = work / 'esp'
(esp / 'EFI/BOOT').mkdir(parents=True)
(esp / 'modules').mkdir()
shutil.copy(target / 'esp/EFI/BOOT/BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
shutil.copy(target / 'esp/dross.elf', esp / 'dross.elf')
for m in ['init', 'pcid', 'usbd', 'fsd']:
    shutil.copy(target / 'esp/modules' / m, esp / 'modules' / m)
base_conf = conf.read_text()


def boot(lines):
    (esp / 'modules/init.conf').write_text(base_conf + lines)
    sock = str(work / 'nbd.sock')
    disk = nbddisk.Disk(str(image), sock)
    vars_ = work / 'vars.fd'
    shutil.copy(firmware[1], vars_)
    cmd = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic', '-smp', str(args.smp), '-m', '2G',
           '-device', 'intel-iommu,intremap=off', '-device', 'qemu-xhci,id=xhci',
           '-drive', f'if=pflash,format=raw,readonly=on,file={firmware[0]}', '-drive', f'if=pflash,format=raw,file={vars_}',
           '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
           '-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick',
           '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', '-monitor', 'none']
    return disk, subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True, errors='replace')


log = open(out / 'console.log', 'w')
failures = []
def fail(what):
    print('FAIL', what, flush=True)
    failures.append(what)


def run_to_end(lines, timeout=400):
    disk, qemu = boot(lines)
    said = []
    def reader():
        for line in qemu.stdout:
            log.write(line)
            if 'SQ ' in line:
                said.append(line[line.index('SQ '):].strip())
    t = threading.Thread(target=reader, daemon=True)
    t.start()
    try:
        code = qemu.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        qemu.kill(); qemu.wait(); code = 'timeout'
    t.join(timeout=5)
    disk.close()
    return code, said


for mode in ['delete', 'wal']:
    t0 = time.time()
    code, said = run_to_end(f'check /bin/busybox 0 sh /test/sq.sh together {mode}\nreboot\n')
    print(*said, f'[{time.time() - t0:.0f} s]', flush=True)
    if code != 33 or any('FAIL' in s for s in said) or not any('read through' in s for s in said):
        fail(f'together {mode}: exit {code}: {said[-4:]}')
rng = random.Random(7)
highest = {'delete': 0, 'wal': 0}
for cut in range(args.cuts):
    mode = ['delete', 'wal'][cut % 2]
    acked = {'n': 0, 'ready': threading.Event()}
    disk, qemu = boot(f'check /bin/busybox 0 sh /test/sq.sh write {mode}\n')
    def reader():
        for line in qemu.stdout:
            log.write(line)
            if 'SQ ack ' in line:
                acked['n'] = max(acked['n'], int(line[line.index('SQ ack ') + 7:].split()[0]))
            elif 'SQ ready' in line:
                acked['ready'].set()
            elif 'SQ FAIL' in line:
                fail(line.strip())
    t = threading.Thread(target=reader, daemon=True)
    t.start()
    if not acked['ready'].wait(120):
        fail(f'cut {cut}: not ready')
    time.sleep(rng.uniform(1, 6))
    qemu.kill(); qemu.wait(); t.join(timeout=5)
    choice = rng.choice(['none', 'all', 'random', 'prefix'])
    disk.crash(lambda p: ct.subset(rng, p, choice))
    disk.close()
    n = acked['n']
    made = n - highest[mode]
    if made > 0:
        print(f'  disk, per commit of {made}: {disk.writes / made:.1f} writes, {disk.jumps / made:.1f} jumps, {disk.regions / made:.1f} regions, {disk.flushes / made:.1f} flushes', flush=True)
    highest[mode] = max(highest[mode], n)
    copy = work / 'copy.img'
    ct.clone(image, copy)
    problem = ct.fsck(copy)
    copy.unlink()
    if problem:
        fail(f'cut {cut}: {problem[:800]}')
    code, said = run_to_end(f'check /bin/busybox 0 sh /test/sq.sh check {mode}\nreboot\n')
    checked = [s for s in said if s.startswith('SQ checked')]
    print(f'cut {cut} {mode} {choice}: {n} commits reported; found {checked}; exit {code}', flush=True)
    if code != 33 or not checked:
        fail(f'cut {cut}: check boot exit {code}: {said[-3:]}')
        continue
    words = checked[0].split()
    if words[2] != 'ok':
        fail(f'cut {cut}: {checked[0]}')
    elif len(words) > 3:
        count, top = words[3].split('|')
        if int(top) < n or int(count) != int(top):
            fail(f'cut {cut}: reported up to {n}, found {checked[0]}')
log.close()
shutil.copy(image, out / 'final.img') if failures else None
shutil.rmtree(work, ignore_errors=True)
print(f'sqlite: {args.cuts} cuts, {sum(highest.values())} commits reported, all checked after every later cut, {len(failures)} failures')
sys.exit(1 if failures else 0)
