#!/usr/bin/env python3
"""How long small requests wait behind a slow disk flush. Boots dross in QEMU on an NBD disk whose flushes take
--flush-ms (a sleep in nbddisk.py, inside this test: nothing else on the machine is loaded), runs stall.c, and places
the disk's flushes among the guest's phases. Prints each phase's latencies and how many flushes it caused.
usage: stall-test.py OUT [--flush-ms N] [--seconds N] [--max-read-ms N]
With --max-read-ms, fails if a small read beside the writers (fsyncs, dirsyncs, commits) took longer than that."""
import argparse, os, re, subprocess, sys, threading, time
from pathlib import Path
here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(here))
import nbddisk
ap = argparse.ArgumentParser()
ap.add_argument('out')
ap.add_argument('--flush-ms', type=float, default=2000)
ap.add_argument('--seconds', type=int, default=20)
ap.add_argument('--max-read-ms', type=float)
ap.add_argument('--timeout', type=int, default=900)
args = ap.parse_args()
out = Path(args.out)
out.mkdir(parents=True, exist_ok=True)
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
target = dross / 'target'
(target / 'linux').mkdir(parents=True, exist_ok=True)
subprocess.run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O2', str(here / 'stall.c'), '-o', str(target / 'linux/stall')], check=True)
image = out / 'disk.img'
image.unlink(missing_ok=True)
subprocess.run([sbin / 'mkfs.ext4', '-q', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0', str(image), '512M'], check=True)
conf = out / 'init.conf'
conf.write_text(f'''check-timeout {args.timeout * 1000}
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1
check stall 0 /disk {args.seconds}
reboot
''')
sock = f'/tmp/stall-{os.getpid()}.sock'
disk = nbddisk.Disk(str(image), sock, flush_delay=args.flush_ms / 1000)
drive = ['-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick']
env = dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', SMP='4', MEM='2G', TIMEOUT=str(args.timeout), INIT_CONF=str(conf))
# The build first, so that boot time is the guest's.
subprocess.run([str(dross / 'build.sh')], cwd=dross, env=env, check=True, stdout=subprocess.DEVNULL)
lines = []
t0 = time.monotonic()
proc = subprocess.Popen([str(dross / 'run-qemu.sh'), *drive], cwd=dross, env=dict(env, PREBUILT='1'), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
with open(out / 'qemu.log', 'w') as log:
    for raw in proc.stdout:
        line = raw.decode(errors='replace').rstrip('\n')
        at = time.monotonic()
        lines.append((at, line))
        log.write(f'{at - t0:9.3f} {line}\n')
code = proc.wait()
flushes = disk.flush_times
disk.close()
begins, ends = {}, {}
for at, line in lines:
    m = re.search(r'ST (begin|end) (\w+)', line)
    if m:
        (begins if m[1] == 'begin' else ends)[m[2]] = at
summary = []
for at, line in lines:
    m = re.search(r'ST (\w+ \S+ (n |none).*|cold read \d+ KiB in .*)', line)
    if m and 'ST raw' not in line:
        summary.append(m[1])
for phase in ['fsync', 'idle', 'fsyncs', 'dirsyncs', 'commits', 'cold']:
    if phase not in begins or phase not in ends:
        summary.append(f'{phase}: did not finish')
        continue
    inside = [(b, e) for b, e in flushes if begins[phase] <= b < ends[phase]]
    busy = sum(e - b for b, e in inside)
    summary.append(f'{phase} disk: {len(inside)} flushes, {busy:.1f} s of {ends[phase] - begins[phase]:.1f} s flushing')
summary.append(f'flush delay {args.flush_ms:.0f} ms; {len(flushes)} flushes in all; qemu exit {code}')
for s in summary:
    print(s)
(out / 'summary.txt').write_text('\n'.join(summary) + '\n')
subprocess.run([sbin / 'e2fsck', '-E', 'journal_only', '-y', str(image)], capture_output=True)
fsck = subprocess.run([sbin / 'e2fsck', '-fn', str(image)], capture_output=True, text=True)
print('e2fsck', fsck.returncode, fsck.stdout.strip().splitlines()[-1] if fsck.stdout else '')
image.unlink()
worst = 0.0
for _, line in lines:
    m = re.search(r'ST (fsyncs|dirsyncs|commits) (stat|open-read) n \d+ .* max ([\d.]+)', line)
    if m:
        worst = max(worst, float(m[3]))
ok = code == 0 and fsck.returncode == 0 and any('ST done' in l for _, l in lines)
if args.max_read_ms is not None and worst > args.max_read_ms:
    print(f'a small read took {worst:.1f} ms, over {args.max_read_ms:.0f}')
    ok = False
sys.exit(0 if ok else 1)
