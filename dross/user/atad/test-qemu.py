#!/usr/bin/env python3
"""Proves atad, the IDE disk driver, on the 32-bit kernel in QEMU's `pc` machine: a PIIX3 IDE controller at the legacy
ports and line 14, as the VAIO's ALi M5229 is in compatibility mode. Each case boots atad with ata-check
(src/bin/ata-check.rs) as its client, and after the run reads the disk images back here.

  disk     a 64 MiB master: identity, size, stamped sectors read back in requests of eight commands, writes across
           command boundaries and at the last sector read back and found on the image, requests past the end refused,
           a flush, and at the run's end a stop that flushes, spins the disk down and takes it off the interrupt
  lba48    the same on a 200 GiB master (sparse), past sector 2^28, with a write across the last 28-bit sector
  slave    a 64 MiB master and a 48 MiB slave on the one channel, each with its own client
  atapi    a CD drive as the slave, refused by name; the master served read-only, every write refused and the image
           unchanged
  empty    a channel with nothing on it: both positions answer that there is no disk
  restart  a write loop while init restarts atad and then ends a run of it as a crash; every write answered is on the
           image afterwards
  tcg      `disk` under TCG with a Pentium CPU model, which faults on any instruction a Pentium lacks

From the Mac (never QEMU here): build, copy to a KVM host, run there and bring the logs to target/atad-logs:
  user/atad/test-qemu.py remote voyage.tdf.sh /storage/scratch/vaio-c1msx-pata [CASE...]
Or by halves: `test-qemu.py build OUT` where the toolchain is, then `OUT/test-qemu.py run OUT [CASE...]` on the host.
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

DROSS = Path(__file__).resolve().parents[2]
SECTOR = 512
MIB = 1 << 20
LBA28_END = 1 << 28
# What ata-check expects stamped 0 at both ends of a disk and on each side of sector 2^28, and where it writes.
STAMPED = 2048
WRITES = [(4096, 600)]

RESOURCES = '''ioport ata-command 0x1f0 8
ioport ata-control 0x3f6 1
gsi ata-irq 14 1
'''
ATAD = ('service atad @ata-command=command %command=0x1f0 @ata-control=control %control=0x3f6 @ata-irq=irq %irq=14 '
        '{clients} {writable}%stop-ms=15000 %end-stop=1\n')


class Case:
    def __init__(self, name, master=None, slave=None, writable=True, mode='disk', accel='kvm', timeout=120):
        """`master` and `slave`: a disk's size in sectors, 'cdrom', or None for nothing at the position."""
        self.name, self.master, self.slave, self.writable, self.mode = name, master, slave, writable, mode
        self.accel, self.timeout = accel, timeout

    def drives(self):
        return [(index, drive) for index, drive in enumerate([self.master, self.slave]) if drive is not None]

    def image(self, index):
        return f'{self.name}-{["master", "slave"][index]}.img'

    def positions(self):
        """The positions atad serves a client: only the master's while it is restarted, as fsd's would be."""
        return [0] if self.mode == 'restart' else [0, 1]

    def conf(self):
        clients = ' '.join(['@disk0=block', '@disk1=block/slave'][index] for index in self.positions())
        lines = [f'# atad test-qemu.py case {self.name}', RESOURCES.rstrip('\n')]
        lines += [f'channel disk{index}' for index in self.positions()]
        if self.mode == 'restart':
            lines += ['channel control', 'initctl control']
        lines.append(ATAD.format(clients=clients, writable='%writable=1 ' if self.writable else '').rstrip('\n'))
        for index in self.positions():
            drive = [self.master, self.slave][index]
            if self.mode == 'restart':
                lines.append('native-check ata-check 0 @disk0=block @control=initctl %mode=restart %target=atad')
            elif isinstance(drive, int):
                writable = '' if self.writable else ' %writable=0'
                lines.append(f'native-check ata-check 0 @disk{index}=block %mode=disk %sectors={drive}{writable}')
            else:
                lines.append(f'native-check ata-check 0 @disk{index}=block %mode=none')
        return '\n'.join(lines) + '\n'


CASES = [
    Case('disk', master=64 * MIB // SECTOR),
    Case('lba48', master=200 * 1024 * MIB // SECTOR),
    Case('slave', master=64 * MIB // SECTOR, slave=48 * MIB // SECTOR),
    Case('atapi', master=64 * MIB // SECTOR, slave='cdrom', writable=False),
    Case('empty'),
    Case('restart', master=64 * MIB // SECTOR, mode='restart'),
    Case('tcg', master=64 * MIB // SECTOR, accel='tcg', timeout=900),
]

BASE = bytes(at * 31 & 255 for at in range(SECTOR))


def sector(lba, stamp):
    """ata-check's `sector`: the address and the stamp, then bytes made from both."""
    add, flip = (lba * 7 + stamp * 101) & 255, lba >> 8 & 255
    body = BASE.translate(bytes(((value + add) & 255) ^ flip for value in range(256)))
    return lba.to_bytes(8, 'little') + stamp.to_bytes(8, 'little') + body[16:]


def stamped(sectors):
    ranges = [(0, min(STAMPED, sectors)), (max(sectors - STAMPED, 0), sectors)]
    if sectors > LBA28_END + STAMPED:
        ranges.append((LBA28_END - STAMPED, LBA28_END + STAMPED))
    return ranges


def writes(sectors):
    found = WRITES + [(sectors - 1, 1)]
    if sectors > LBA28_END + STAMPED:
        found.append((LBA28_END - 1 - 300, 600))
    return found


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


def build(out):
    """Each case's kernel and bundle, with this script and run-qemu.sh, in `out`."""
    out.mkdir(parents=True, exist_ok=True)
    for case in CASES:
        conf = out / f'{case.name}.conf'
        conf.write_text(case.conf())
        bundle = f'atad-{case.name}'
        run(DROSS / 'i586/build.sh', 'bundle', bundle, conf, 'atad', 'atad=ata-check', cwd=DROSS)
        for suffix in ('kernel', 'bundle'):
            shutil.copy(DROSS / f'target/i586/{bundle}.{suffix}', out / f'{bundle}.{suffix}')
    shutil.copy(DROSS / 'i586/run-qemu.sh', out / 'run-qemu.sh')
    shutil.copy(Path(__file__), out / 'test-qemu.py')


def prepare(case, directory):
    """The case's disk images: sparse, with the stamped ranges written."""
    for index, drive in case.drives():
        if drive == 'cdrom':
            continue
        path = directory / case.image(index)
        path.unlink(missing_ok=True)
        with path.open('wb') as image:
            image.truncate(drive * SECTOR)
            for first, end in stamped(drive):
                image.seek(first * SECTOR)
                image.write(b''.join(sector(lba, 0) for lba in range(first, end)))


def digest(path):
    hashed = hashlib.sha256()
    with path.open('rb') as image:
        for chunk in iter(lambda: image.read(MIB), b''):
            hashed.update(chunk)
    return hashed.hexdigest()


def holds(image, first, count, stamp):
    """None if `count` sectors at `first` hold `stamp`, else what is wrong."""
    image.seek(first * SECTOR)
    data = image.read(count * SECTOR)
    for at in range(count):
        if data[at * SECTOR:(at + 1) * SECTOR] != sector(first + at, stamp):
            return f'sector {first + at} does not hold stamp {stamp}'
    return None


def check_image(case, directory, text, before):
    for index, drive in case.drives():
        if drive == 'cdrom':
            continue
        path = directory / case.image(index)
        if not case.writable:
            if digest(path) != before[index]:
                return f'{path.name} changed on a read-only run'
            continue
        with path.open('rb') as image:
            if case.mode == 'restart':
                slots = re.findall(r'ata-check: slot \d+ at (\d+) stamp (\d+)', text)
                if not slots:
                    return 'ata-check logged no slots'
                for first, stamp in slots:
                    if (wrong := holds(image, int(first), 64, int(stamp))) is not None:
                        return f'{path.name}: {wrong}'
                continue
            written = writes(drive)
            for first, count in written:
                if (wrong := holds(image, first, count, 1)) is not None:
                    return f'{path.name}: {wrong}'
            overwritten = {lba for first, count in written for lba in range(first, first + count)}
            for first, end in stamped(drive):
                for lba in range(first, end):
                    if lba not in overwritten and (wrong := holds(image, lba, 1, 0)) is not None:
                        return f'{path.name}: {wrong}'
    return None


def check_log(case, text):
    names = ['master', 'slave']
    for index, drive in enumerate([case.master, case.slave]):
        line = re.search(rf'atad: {names[index]}: (.*)', text)
        if line is None:
            return f'atad did not say what the {names[index]} is'
        found = line.group(1)
        if isinstance(drive, int) and not (found.startswith('QEMU HARDDISK') and f': {drive} sectors of 512 bytes' in found):
            return f'the {names[index]} is "{found}", not a disk of {drive} sectors'
        if drive == 'cdrom' and not found.startswith('ATAPI device QEMU DVD-ROM: not a disk, not served'):
            return f'the {names[index]} is "{found}", not the refused CD drive'
        if drive is None and found != 'no device':
            return f'the {names[index]} is "{found}" where there is none'
    stops = re.findall(r'atad: run (\d+) stopped as asked: flushed=(\d) parked=(\d) quiet=(\d); (\d+) commands, (\d+) interrupts', text)
    if not stops or stops[-1][1:4] != ('1', '1', '1'):
        return f'no clean stop at the end: {stops}'
    if any(isinstance(drive, int) for drive in (case.master, case.slave)) and int(stops[-1][5]) == 0:
        return 'no interrupt served'
    checkers = re.findall(r'ata-check: (\w+): (\d+) passed, (\d+) failed', text)
    if len(checkers) != len(case.positions()) or any(failed != '0' for *_, failed in checkers):
        return f'ata-check: {checkers}'
    if case.mode == 'restart':
        for wanted in ('service atad: start 2', 'service atad: start 3', 'initctl Restart atad done', 'initctl Kill atad done'):
            if wanted not in text:
                return f'no "{wanted}" in the log'
    if 'all checks passed' not in text:
        return 'init did not report every check passed'
    return None


def boot(case, directory, logs):
    started = time.monotonic()
    prepare(case, directory)
    # Only a read-only run's images are compared whole: a writable one's are checked where they were written.
    before = {index: digest(directory / case.image(index)) for index, drive in case.drives() if drive != 'cdrom' and not case.writable}
    arguments = ['-nic', 'none']
    for index, drive in case.drives():
        if drive == 'cdrom':
            arguments += ['-drive', f'if=ide,index={index},media=cdrom']
        else:
            arguments += ['-drive', f'file={case.image(index)},if=ide,index={index},format=raw']
    log = logs / f'{time.strftime("%Y%m%d-%H%M%S")}-{case.name}.log'
    environment = {**os.environ, 'ACCEL': case.accel, 'TIMEOUT': str(case.timeout)}
    bundle = f'atad-{case.name}'
    result = subprocess.run(['sh', 'run-qemu.sh', f'{bundle}.kernel', f'{bundle}.bundle', str(log), *arguments],
                            cwd=directory, env=environment, capture_output=True, text=True)
    text = log.read_text(errors='replace')
    failure = None if result.returncode == 0 else f'run-qemu.sh: {result.stderr.strip()}'
    failure = failure or check_log(case, text) or check_image(case, directory, text, before)
    print(f'{case.name}: {"PASS" if failure is None else "FAIL: " + failure} in {time.monotonic() - started:.0f} s; '
          f'log {log}', flush=True)
    if failure is None:
        for index, _ in case.drives():
            (directory / case.image(index)).unlink(missing_ok=True)
    return failure is None


def remote(host, directory, names):
    out = DROSS / 'target/atad-test'
    build(out)
    run('ssh', '-o', 'BatchMode=yes', host, f'mkdir -p {directory}/logs')
    run('scp', '-q', *sorted(out.iterdir()), f'{host}:{directory}/')
    status = subprocess.run(['ssh', '-o', 'BatchMode=yes', host, f'python3 {directory}/test-qemu.py run {directory} {" ".join(names)}'])
    logs = DROSS / 'target/atad-logs'
    logs.mkdir(parents=True, exist_ok=True)
    run('rsync', '-a', f'{host}:{directory}/logs/', f'{logs}/')
    return status.returncode == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('build').add_argument('out', type=Path)
    runner = commands.add_parser('run')
    runner.add_argument('directory', type=Path)
    runner.add_argument('cases', nargs='*')
    far = commands.add_parser('remote')
    far.add_argument('host')
    far.add_argument('directory')
    far.add_argument('cases', nargs='*')
    arguments = parser.parse_args()
    unknown = set(getattr(arguments, 'cases', [])) - {case.name for case in CASES}
    if unknown:
        parser.error(f'no such case: {", ".join(sorted(unknown))}')
    if arguments.command == 'build':
        build(arguments.out.resolve())
        return
    if arguments.command == 'remote':
        sys.exit(0 if remote(arguments.host, arguments.directory, arguments.cases) else 1)
    directory = arguments.directory.resolve()
    logs = directory / 'logs'
    logs.mkdir(exist_ok=True)
    passed = True
    for case in CASES:
        if not arguments.cases or case.name in arguments.cases:
            passed &= boot(case, directory, logs)
    sys.exit(0 if passed else 1)


if __name__ == '__main__':
    main()
