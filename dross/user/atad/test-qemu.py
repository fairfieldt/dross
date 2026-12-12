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

The same by bus-master DMA (`%dma=udma`, with pcid in the bundle), on QEMU's PIIX3 as the firmware left it, each
disk's sector 0 read both ways and matched before anything goes by DMA:
  dma          `disk` with a CD drive as the slave, which stays in programmed I/O
  dma-lba48    `lba48`, in READ and WRITE DMA EXT past sector 2^28
  dma-restart  `restart`
  dma-stall    `disk` on an image QEMU throttles to 2 KiB/s, so that the second DMA command doesn't end in its 30
               seconds: atad resets the channel and goes on in programmed I/O, and once it says so the throttle is
               lifted (through QEMU's monitor) and the run must end as `disk` does
  dma-tcg      `dma` under TCG
And the VAIO's stages (vaio/ide-dma-*.conf) on the PIIX3:
  dma-survey   `atapi` with `%dma=survey`: the controller's registers and the engine's read and said, what the
               setup would do, and nothing by DMA; no physical-DMA grant
  dma-once     `atapi` with `%dma=once`: the proof's one DMA read, and then programmed I/O
  dma-reads    `disk` with `%dma=reads %dma-proof=4096`: 2 MiB proven, reads by DMA, writes in programmed I/O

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
import socket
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
        '{clients} {writable}%stop-ms=15000 %end-stop=1{dma}\n')
GRANT = ' @resource/dma-physical=resource/dma-physical'
# What the stalled DMA case throttles its image to, in bytes a second: one command of 128 KiB takes a minute.
STALL_BPS = 2048


class Case:
    def __init__(self, name, master=None, slave=None, writable=True, mode='disk', accel='kvm', timeout=120, dma=None,
                 stall=False, proof=None):
        """`master` and `slave`: a disk's size in sectors, 'cdrom', or None for nothing at the position. `dma`: atad's
        `%dma` (udma, reads, once or survey), or None; `proof`: its `%dma-proof`; `stall`: the master's image is
        throttled until atad says DMA has ended."""
        self.name, self.master, self.slave, self.writable, self.mode = name, master, slave, writable, mode
        self.accel, self.timeout, self.dma, self.stall, self.proof = accel, timeout, dma, stall, proof

    def dma_words(self):
        if self.dma is None:
            return ''
        words = f' %dma={self.dma}' + (f' %dma-proof={self.proof}' if self.proof else '')
        return words + ('' if self.dma == 'survey' else GRANT)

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
        lines.append(ATAD.format(clients=clients, writable='%writable=1 ' if self.writable else '', dma=self.dma_words()).rstrip('\n'))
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
    Case('dma', master=64 * MIB // SECTOR, slave='cdrom', dma='udma'),
    Case('dma-lba48', master=200 * 1024 * MIB // SECTOR, dma='udma'),
    Case('dma-restart', master=64 * MIB // SECTOR, mode='restart', dma='udma'),
    Case('dma-stall', master=64 * MIB // SECTOR, dma='udma', stall=True, timeout=240),
    Case('dma-tcg', master=64 * MIB // SECTOR, slave='cdrom', dma='udma', accel='tcg', timeout=900),
    Case('dma-survey', master=64 * MIB // SECTOR, slave='cdrom', writable=False, dma='survey'),
    Case('dma-once', master=64 * MIB // SECTOR, slave='cdrom', writable=False, dma='once'),
    Case('dma-reads', master=64 * MIB // SECTOR, dma='reads', proof=4096),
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
        packages = ['pcid'] * (case.dma is not None) + ['atad', 'atad=ata-check']
        run(DROSS / 'i586/build.sh', 'bundle', bundle, conf, *packages, cwd=DROSS)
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
        # The position's own line, among the DMA setup's and the survey's lines about the same disk.
        lines = [found for found in re.findall(rf'atad: {names[index]}: (.*)', text)
                 if not found.startswith(('Ultra DMA', 'words ', '%dma=', 'the proof', 'controller timing', 'sector '))]
        if not lines:
            return f'atad did not say what the {names[index]} is'
        found = lines[0]
        if isinstance(drive, int) and not (found.startswith('QEMU HARDDISK') and f': {drive} sectors of 512 bytes' in found):
            return f'the {names[index]} is "{found}", not a disk of {drive} sectors'
        if drive == 'cdrom' and not found.startswith('ATAPI device QEMU DVD-ROM: not a disk, not served'):
            return f'the {names[index]} is "{found}", not the refused CD drive'
        if drive is None and found != 'no device':
            return f'the {names[index]} is "{found}" where there is none'
    stops = re.findall(r'atad: run (\d+) stopped as asked: flushed=(\d) parked=(\d) quiet=(\d); (\d+) commands, (\d+) interrupts'
                       r'.*, (\d+) by DMA(.*)', text)
    if not stops or stops[-1][1:4] != ('1', '1', '1'):
        return f'no clean stop at the end: {stops}'
    if any(isinstance(drive, int) for drive in (case.master, case.slave)) and int(stops[-1][5]) == 0:
        return 'no interrupt served'
    if (wrong := check_dma(case, text, stops)) is not None:
        return wrong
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


def check_dma(case, text, stops):
    """None if DMA went as the case has it: never asked for, or set up on the PIIX3 with the master in Ultra DMA 5,
    the last run's data moved by DMA and its memory given back, and DMA ended only where the case stalls it."""
    by_dma, after = int(stops[-1][6]), stops[-1][7]
    if case.dma in (None, 'survey'):
        if 'DMA on' in text or by_dma != 0 or after:
            return 'DMA where none was asked for'
        if case.dma == 'survey':
            return check_survey(case, text)
        return None
    if not re.search(r'atad: DMA on 00:01\.1 \(8086:7010 revision 0x[0-9a-f]{2}\), bus-master ports 0x[0-9a-f]+: the '
                     r'controller\'s timing as the firmware left it', text):
        return 'atad did not set DMA up on the PIIX3'
    proof = case.proof or 1
    sectors = '1 sector' if proof == 1 else f'{proof} sectors'
    if not re.search(rf'atad: master: Ultra DMA 5 proven: {sectors} by DMA match programmed I/O byte for byte; DMA \d+ us '
                     r'\(\d+ kB/s\), programmed I/O \d+ us \(\d+ kB/s\)', text):
        return f'no proof of DMA over {sectors}'
    if case.dma == 'once':
        if not re.search(r'atad: DMA ends for this run after its proof, as asked \(%dma=once\): programmed I/O from now on', text):
            return 'DMA did not end after its proof'
        if re.search(r'atad: master: .*, Ultra DMA', text) or by_dma != 1:
            return f'the master is driven by DMA after the proof ({by_dma} commands by DMA)'
        if after != '; bus mastering off, DMA memory given back':
            return f'the run ended with "{after}"'
        return None
    if not re.search(r'atad: master: .*, Ultra DMA 5$', text, re.MULTILINE):
        return 'the master is not driven in Ultra DMA 5'
    if case.slave is not None and re.search(r'atad: slave: .*Ultra DMA', text):
        return 'the slave is driven by DMA'
    if by_dma == 0 or after != '; bus mastering off, DMA memory given back':
        return f'the last run moved {by_dma} commands by DMA and ended with "{after}"'
    ended = 'DMA ends for this run' in text
    if case.stall:
        stalled = re.search(r'atad: master: READ DMA of \d+ sectors at \d+: not ended in time, status 0x[0-9a-f]+ \([^)]*\); '
                            r'attempt 1, sending it again', text)
        if not (stalled and ended):
            return 'no DMA command stalled and handed the run to programmed I/O'
    elif ended:
        return 'DMA ended where nothing stalled it'
    return None


def check_survey(case, text):
    """None if `%dma=survey` said what the PIIX3 and its engine hold and what the setup would do with the master."""
    wanted = [
        r'atad: DMA survey, read and not written: 00:01\.1 \(8086:7010 revision 0x[0-9a-f]{2}, interface 0x[0-9a-f]{2}\)',
        r'atad: command 0x[0-9a-f]{4} \(I/O on, bus mastering (on|off)\), status 0x[0-9a-f]{4}, latency \d+, BAR4 0x[0-9a-f]{8}',
        r'atad: 0x40:( [0-9a-f]{2}){16}',
        r'atad: 0x50:( [0-9a-f]{2}){16}',
        r'atad: bus master at 0x[0-9a-f]+: primary command 0x00 status 0x[0-9a-f]{2} table 0x[0-9a-f]{8}; secondary',
        r'atad: %dma=udma would keep the controller\'s timing as the firmware left it',
        r'atad: master: words 49 0x[0-9a-f]{4} 53 0x[0-9a-f]{4} 63 0x[0-9a-f]{4} 88 0x[0-9a-f]{4} 93 0x[0-9a-f]{4}: the disk sees',
        r'atad: master: %dma=udma would drive it in Ultra DMA 5, as it is set',
    ]
    for pattern in wanted:
        if not re.search(pattern, text):
            return f'the survey has no line like {pattern}'
    return None


def lift_throttle(monitor):
    """Has QEMU's monitor at the socket `monitor` lift the master image's throttle; returns what it answered."""
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(10)
        connection.connect(str(monitor))
        answer = b''
        for command in (None, b'block_set_io_throttle ide0-hd0 0 0 0 0 0 0\n'):
            if command is not None:
                connection.sendall(command)
            while not answer.endswith(b'(qemu) '):
                answer += connection.recv(4096)
            answer += b'\n'
    return answer.decode(errors='replace')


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
            throttle = f',throttling.bps-total={STALL_BPS}' if case.stall and index == 0 else ''
            arguments += ['-drive', f'file={case.image(index)},if=ide,index={index},format=raw{throttle}']
    monitor = directory / f'{case.name}.monitor'
    if case.stall:
        monitor.unlink(missing_ok=True)
        arguments += ['-monitor', f'unix:{monitor},server=on,wait=off']
    log = logs / f'{time.strftime("%Y%m%d-%H%M%S")}-{case.name}.log'
    environment = {**os.environ, 'ACCEL': case.accel, 'TIMEOUT': str(case.timeout)}
    bundle = f'atad-{case.name}'
    # Watched from the start: run-qemu.sh empties it only once QEMU's arguments are worked out.
    log.write_text('')
    qemu = subprocess.Popen(['sh', 'run-qemu.sh', f'{bundle}.kernel', f'{bundle}.bundle', str(log), *arguments],
                            cwd=directory, env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    lifted = None
    if case.stall:
        while qemu.poll() is None and 'DMA ends for this run' not in log.read_text(errors='replace'):
            time.sleep(0.2)
        if qemu.poll() is None:
            lifted = lift_throttle(monitor)
            print(f'{case.name}: throttle lifted after {time.monotonic() - started:.0f} s', flush=True)
    _, errors = qemu.communicate()
    monitor.unlink(missing_ok=True)
    # The kernel's serial lines end in CR LF.
    text = log.read_text(errors='replace').replace('\r\n', '\n')
    failure = None if qemu.returncode == 0 else f'run-qemu.sh: {errors.strip()}'
    if case.stall and lifted is None:
        failure = failure or 'QEMU ended before atad ended DMA'
    elif lifted is not None and 'Error' in lifted:
        failure = failure or f'the monitor answered: {lifted.strip()}'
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
