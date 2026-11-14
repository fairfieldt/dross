#!/usr/bin/env python3
"""Check logd, the kernel log on the data disk, across a reset, in an AArch64 QEMU guest under HVF.

Two boots on one disk. Boot 1 runs logd as an init `service` (%unix=1), logs a marker, ships a new logd (init
stops the running one and starts the shipped file), logs a second marker, kills logd (init starts it again) and
logs a third, then resets. Boot 2 logs its own marker and resets. Read on the host afterwards: kernel.1.log must hold
boot 1's three markers and kernel.log boot 2's, each in increasing record order with no record twice. Build first,
from dross/:
  sh aarch64/build.sh virtio
"""
import argparse
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

SBIN = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
LOG = '/disk/log'

def start(before='', writable=True):
    return ('channel disk\nchannel fsready\nmount root /disk\n' + guest.VIRTIOD.format(extra='@disk=disk')
            + 'native fsd @disk=block @root=service @fsready=ready' + (' %writable=1' if writable else '') + '\n'
            + 'require fsready 60000 7265616479\n' + before
            + f'service /usr/bin/logd %unix=1 %stop-ms=500 {LOG}\n')


# unixd may log 256 KiB at once and 64 KiB a second after that, so filling the ring takes about 15 s.
FLOOD = b"""for i in $(seq 1 20); do
    seq 1 800 | sed 's/$/ logd-flood-line, written to fill the ring past its oldest records/' > /dev/kmsg
    sleep 1
done
"""


# A record longer than 4 KiB, as unixd makes of a long line: no reader may stop at it.
LONG = b"head -c 5000 /dev/zero | tr '\\0' x > /dev/kmsg\n"


def mark(text):
    # init logs each check's command line, so the marker reaches the kernel log through init.
    return f'check /bin/busybox 0 true {text}\n'


BOOTS = [
    start() + mark('logd-marker-boot-1') + 'sleep 3000\n'
    + 'check /bin/busybox 0 sh /ship-logd.sh\nsleep 6000\n'
    + mark('logd-marker-boot-1-after-ship')
    # A run killed within five seconds of its start would count as a shipped build that fails at once.
    + 'sleep 6000\n'
    + 'check /bin/busybox 0 killall -9 logd\nsleep 2000\n'
    + mark('logd-marker-boot-1-after-kill') + 'sleep 3000\nreboot\n',
    # More than the kernel's 1 MiB ring before logd starts: its first records are gone when it reads.
    start('check /bin/busybox 0 sh /flood-kmsg.sh\n') + 'sleep 1000\ncheck /bin/busybox 0 sh /long-line.sh\n'
    + mark('logd-marker-boot-2') + 'sleep 3000\nreboot\n',
    # The same disk served read-only: logd must write nothing, not even its directory, and must not exit (init
    # would start it again every few seconds).
    start(writable=False) + 'sleep 12000\ncheck /usr/bin/initctl 0 list\nreboot\n',
]


def records(text, path):
    """The SEQs of a log's records, which must only increase."""
    seqs = [int(m.group(1)) for m in re.finditer(r'^\d+,(\d+),\d+,[^;]*;', text, re.M)]
    if not seqs or any(b <= a for a, b in zip(seqs, seqs[1:])):
        repeated = sorted({b for a, b in zip(seqs, seqs[1:]) if b <= a})[:10]
        raise SystemExit(f'{path}: records out of order or written twice (at {repeated}); {len(seqs)} records')
    # None missing after the first: logd reads faster than these boots log.
    if len(seqs) != seqs[-1] - seqs[0] + 1:
        raise SystemExit(f'{path}: {seqs[-1] - seqs[0] + 1 - len(seqs)} records missing between {seqs[0]} and {seqs[-1]}')
    return seqs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle, disk and guest logs')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    logd = work / 'logd'
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/logd.c'), '-o', str(logd)],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    # init splits its lines on spaces, so the shell command lives in a script. The shipped file has the same
    # bytes as the built-in; init starts it all the same, as it is not what runs.
    ship = b'mkdir -p /tmp/services && cp /usr/bin/logd /tmp/services/logd && /usr/bin/initctl restart logd\n'
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, data in [('usr/bin/logd', logd.read_bytes()), ('ship-logd.sh', ship), ('flood-kmsg.sh', FLOOD),
                           ('long-line.sh', LONG)]:
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    disk = work / 'disk.img'
    (work / 'disk-root').mkdir()
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(disk), '64', str(work / 'disk-root')],
                   check=True, stdout=subprocess.DEVNULL)
    import hashlib
    for number, conf in enumerate(BOOTS, 1):
        if number == 3:
            before_read_only = hashlib.sha256(disk.read_bytes()).hexdigest()
        machine = guest.Guest(work, conf, disk=disk, modules=[('rootfs.tar', rootfs)], rootfs=False)
        try:
            machine.finish(120)
        finally:
            machine.close()
        shutil.copy(machine.log, work / f'boot-{number}.log')
    serial = [(work / f'boot-{n}.log').read_text(errors='replace') for n in (1, 2, 3)]
    if hashlib.sha256(disk.read_bytes()).hexdigest() != before_read_only:
        raise SystemExit('boot 3 changed the disk through a read-only mount')
    if 'logd: /disk/log is on a read-only filesystem' not in serial[2]:
        raise SystemExit('boot 3: logd did not say the disk is read-only')
    if 'service logd: exited' in serial[2] or 'service logd: start 2' in serial[2]:
        raise SystemExit('boot 3: logd exited on the read-only disk, so init restarts it')
    print('read-only disk: logd wrote nothing and stayed idle', flush=True)
    needed = ['logd: /disk/log/kernel.log, a new boot after record -1', 'service logd: restarting for initctl',
              'service logd: start 2, shipped', 'service logd: start 3, shipped', 'logd-marker-boot-1-after-kill']
    missing = [line for line in needed if line not in serial[0]]
    missing += [] if re.search(r'logd: /disk/log/kernel.log, continuing after record \d+', serial[0]) else ['continuing']
    missing += [] if 'logd: /disk/log/kernel.log, a new boot' in serial[1] else ['boot 2: a new boot']
    if missing:
        raise SystemExit(f'missing from the guest logs: {"; ".join(missing)} (see {work})')

    def read(name):
        result = subprocess.run([str(SBIN / 'debugfs'), '-R', f'cat /log/{name}', str(disk)], capture_output=True)
        text = result.stdout.decode(errors='replace')
        (work / name).write_text(text)
        return text

    previous, current = read('kernel.1.log'), read('kernel.log')
    for text, name, present, absent in [
            (previous, 'kernel.1.log', ['boot-1 ', 'boot-1-after-ship', 'boot-1-after-kill'], ['boot-2']),
            (current, 'kernel.log', ['boot-2'], ['boot-1'])]:
        seqs = records(text, name)
        for marker in present:
            if f'logd-marker-{marker}' not in text:
                raise SystemExit(f'{name}: no logd-marker-{marker.strip()} (see {work / name})')
        for marker in absent:
            if f'logd-marker-{marker}' in text:
                raise SystemExit(f'{name}: holds logd-marker-{marker} (see {work / name})')
        print(f'{name}: {len(seqs)} records, {seqs[0]} to {seqs[-1]}, none twice; markers {", ".join(present)}')
    # Boot 1's log is whole; boot 2's lost its oldest records to the flood, and says how many.
    if records(previous, 'kernel.1.log')[0] != 0 or 'were lost' in previous:
        raise SystemExit('kernel.1.log: boot 1 lost records')
    first = records(current, 'kernel.log')[0]
    lost = re.match(r'logd: (\d+) kernel log records were lost before logd read them\n', current)
    if first == 0 or not lost or int(lost.group(1)) != first:
        raise SystemExit(f'kernel.log: starts at record {first} without a line saying {first} were lost')
    print(f'kernel.log: starts with "{lost.group(0).strip()}"')
    if not re.search(r'^\d+,\d+,\d+,-;unixd: console: x{4000,}$', current, re.M):
        raise SystemExit('kernel.log: no record of the long line')
    print('kernel.log: holds the record longer than 4 KiB')
    if read('kernel.2.log'):
        raise SystemExit('kernel.2.log: a boot before the first')
    print('kernel log across a reset: pass')


if __name__ == '__main__':
    main()
