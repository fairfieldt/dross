#!/usr/bin/env python3
"""Boots dross in QEMU with fsbench on a fresh disposable image. --nbd counts the guest's flushes and writes at the disk;
without it the disk is a raw file, as in the other disk tests. usage: bench.py OUT [--nbd] [--flush-ms N] [FILES MIB]"""
import argparse, os, shutil, subprocess, sys, threading, time
from pathlib import Path
here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(here))
import nbddisk
ap = argparse.ArgumentParser()
ap.add_argument('out')
ap.add_argument('--nbd', action='store_true')
ap.add_argument('--flush-ms', type=float, default=0)
ap.add_argument('--files', default='2000')
ap.add_argument('--mib', default='256')
ap.add_argument('--image-mib', type=int, default=1024)
ap.add_argument('--timeout', type=int, default=1200)
ap.add_argument('--fsyncs', default='200')
ap.add_argument('--chunk', default='1048576', help='bytes per write of the large file')
ap.add_argument('--per', default='', help='what to divide the disk counts by, named')
ap.add_argument('--per-count', type=float, default=1)
args = ap.parse_args()
out = Path(args.out)
out.mkdir(parents=True, exist_ok=True)
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
target = dross / 'target'
subprocess.run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O2', str(here / 'fsbench.c'), '-o', str(target / 'linux/fsbench')], check=True)
image = out / 'disk.img'
image.unlink(missing_ok=True)
subprocess.run([sbin / 'mkfs.ext4', '-q', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed', str(image), f'{args.image_mib}M'], check=True)
conf = out / 'init.conf'
conf.write_text(f'''check-timeout 3000000
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
check fsbench 0 /disk {args.files} {args.mib} {args.fsyncs} {args.chunk}
reboot
''')
disk = None
if args.nbd:
    sock = f'/tmp/bench-{os.getpid()}.sock'
    disk = nbddisk.Disk(str(image), sock, flush_delay=args.flush_ms / 1000)
    drive = ['-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick']
else:
    drive = ['-drive', f'if=none,id=stick,format=raw,file={image}', '-device', 'usb-storage,bus=xhci.0,drive=stick']
env = dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', SMP='4', MEM='2G', TIMEOUT=str(args.timeout), INIT_CONF=str(conf))
log = out / 'qemu.log'
t0 = time.time()
with open(log, 'w') as f:
    code = subprocess.run([str(dross / 'run-qemu.sh'), *drive], cwd=dross, env=env, stdout=f, stderr=subprocess.STDOUT).returncode
for line in log.read_text(errors='replace').splitlines():
    if 'fsbench:' in line or 'panic' in line:
        print(line)
print('qemu exit', code, f'{time.time() - t0:.1f} s')
if disk:
    print(f'disk: {disk.writes} writes, {disk.jumps} jumps, {disk.regions} regions over flushes, {disk.written >> 20} MiB, {disk.flushes} flushes, read {disk.read_bytes >> 20} MiB')
    if args.per:
        print(f'per {args.per}: {disk.writes / args.per_count:.1f} writes, {disk.jumps / args.per_count:.1f} jumps, {disk.regions / args.per_count:.1f} regions, {disk.flushes / args.per_count:.1f} flushes, {disk.written / args.per_count / 1024:.0f} KiB')
    disk.close()
subprocess.run([sbin / 'e2fsck', '-E', 'journal_only', '-y', str(image)], capture_output=True)
fsck = subprocess.run([sbin / 'e2fsck', '-fn', str(image)], capture_output=True, text=True)
print('e2fsck', fsck.returncode, fsck.stdout.strip().splitlines()[-1] if fsck.stdout else '')
image.unlink()
sys.exit(0 if code == 0 and fsck.returncode == 0 else 1)
