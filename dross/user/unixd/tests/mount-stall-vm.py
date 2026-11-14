#!/usr/bin/env python3
"""Check that a mount whose server hasn't started holds up nobody but its caller, in an AArch64 QEMU guest under HVF.

init.conf's `mount late /late` comes long before the fsd that serves it. Meanwhile one shell lists / (which looks at
/late too) four times a second; another looks into /late, reads /proc/mounts and then retries until /late answers; and
init starts a program from the root. Each prints the guest's uptime around what it does. Every one must finish
promptly, the looks into /late failing while nothing serves it, and /late must work once fsd does. Build
first, from dross/:
  sh aarch64/build.sh virtio
  python3 unix/build.py --arch aarch64
"""
import argparse
import io
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

# Seconds. A lookup that waits for the late server takes until fsd starts, 8 s or more after the toucher's look;
# without a stall each takes milliseconds.
PROMPT = 1.0
# Between two of the lister's rounds, which sleep a quarter of a second each.
GAP = 2.0

CONF = ('channel disk\nchannel fsready\nchannel go\nmount late /late\n' + guest.VIRTIOD.format(extra='@disk=disk')
        # `wait` ends init's early pass, so what follows runs in order.
        + 'send go go\nwait go 5000\n'
        + 'start /bin/busybox sh /lister.sh\nsleep 1500\n'
        + 'start /bin/busybox sh /toucher.sh\nsleep 1500\n'
        # init's own lookup of a program on the root, while /late has no server.
        + 'check /bin/busybox 0 sh /init-check.sh\nsleep 6000\n'
        + 'native fsd @disk=block @late=service @fsready=ready %writable=1\n'
        + 'require fsready 60000 7265616479\ncheck /bin/busybox 0 sh /ready.sh\n'
        + 'sleep 1500\ncheck /bin/busybox 0 sh /after.sh\n'
        + 'check /bin/busybox 0 sh /stop-lister.sh\nsleep 1000\nreboot\n')

NOW = 'read now rest < /proc/uptime\n'
SCRIPTS = {
    'lister.sh': ('i=0\nwhile [ $i -lt 200 ] && [ ! -e /tmp/lister-stop ]; do\n'
                  '    read a rest < /proc/uptime\n    ls / > /dev/null 2>&1\n    read b rest < /proc/uptime\n'
                  '    echo "mount-stall: list $i $a $b"\n    i=$((i + 1))\n    sleep 0.25\ndone\n'
                  'echo "mount-stall: lister done after $i"\n'),
    'toucher.sh': (NOW + 'echo "mount-stall: touch start $now"\n'
                   'out=$(ls /late 2>&1); rc=$?\n' + NOW
                   + 'echo "mount-stall: touch ls rc=$rc $now $out"\n'
                   'cat /proc/mounts > /tmp/mounts; rc=$?\n' + NOW
                   + 'echo "mount-stall: touch mounts rc=$rc $now $(grep -c . /tmp/mounts)"\n'
                   'tries=1\nuntil ls /late > /dev/null 2>&1; do tries=$((tries + 1)); sleep 0.25; done\n' + NOW
                   + 'echo "mount-stall: touch served after $tries tries at $now"\n'),
    'init-check.sh': NOW + 'echo "mount-stall: init-check $now"\n',
    'ready.sh': NOW + 'echo "mount-stall: ready $now"\n',
    'after.sh': ('set -e\nmkdir /late/made\necho written > /late/made/file\n'
                 'test "$(cat /late/made/file)" = written\nls /late\necho "mount-stall: after ok"\n'),
    'stop-lister.sh': 'touch /tmp/lister-stop\n',
}


def number(line, label):
    match = re.search(label, line)
    if not match:
        raise SystemExit(f'cannot read {label!r} from {line!r}')
    return match


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle, disk and guest log')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, text in SCRIPTS.items():
            data = text.encode()
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    disk = work / 'disk.img'
    (work / 'disk-root').mkdir()
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(disk), '64', str(work / 'disk-root')],
                   check=True, stdout=subprocess.DEVNULL)
    machine = guest.Guest(work, CONF, disk=disk, modules=[('rootfs.tar', rootfs)], rootfs=False)
    finished = None
    try:
        machine.finish(90)
        finished = True
    except RuntimeError as error:
        finished = error
    finally:
        machine.close()
        shutil.copy(machine.log, work / 'serial.log')
    log = machine.output.decode(errors='replace').replace('\r', '')
    lines = [line[line.index('mount-stall: '):] for line in log.splitlines() if 'mount-stall: ' in line]
    failures = [f'init: {line.strip()}' for line in log.splitlines() if 'init.conf: no file' in line]

    def first(prefix, pattern):
        found = [line for line in lines if line.startswith('mount-stall: ' + prefix)]
        return number(found[0], pattern) if found else None

    rounds = [tuple(map(float, number(line, r'list \d+ ([\d.]+) ([\d.]+)').groups()))
              for line in lines if line.startswith('mount-stall: list ')]
    ready = first('ready ', r'ready ([\d.]+)')
    ready = float(ready.group(1)) if ready else None
    # While /late had no server: from the lister's first round until fsd said it was ready.
    during = [r for r in rounds if ready is None or r[0] < ready]
    print(f'lister: {len(rounds)} rounds of ls /, {len(during)} before /late had a server'
          + (f' (at {ready:.2f} s)' if ready else ' (it never had one)') + ', longest '
          f'{max((b - a for a, b in rounds), default=0):.2f} s, longest gap between rounds '
          f'{max((b - a for (a, _), (b, _) in zip(rounds, rounds[1:])), default=0):.2f} s')
    if len(during) < 4:
        failures.append(f'only {len(during)} listings of / before /late had a server')
    failures += [f'ls / took {b - a:.2f} s from {a:.2f} s' for a, b in rounds if b - a > PROMPT][:5]
    failures += [f'no ls / from {a:.2f} to {b:.2f} s' for (a, _), (b, _) in zip(rounds, rounds[1:]) if b - a > GAP][:5]
    touch = first('touch start ', r'start ([\d.]+)')
    if not touch:
        failures.append('init could not start the toucher')
    else:
        start = float(touch.group(1))
        looked = first('touch ls ', r'rc=(\d+) ([\d.]+) ?(.*)')
        if not looked:
            failures.append('the toucher\'s look into /late never returned')
        else:
            took = float(looked.group(2)) - start
            print(f'toucher: ls /late at {start:.2f} s returned rc={looked.group(1)} in {took:.2f} s: '
                  f'{looked.group(3)!r}')
            if took > PROMPT or looked.group(1) == '0':
                failures.append(f'ls /late without a server took {took:.2f} s, rc={looked.group(1)}')
            mounts = first('touch mounts ', r'rc=(\d+) ([\d.]+)')
            if not mounts:
                failures.append('reading /proc/mounts never returned')
            else:
                took = float(mounts.group(2)) - float(looked.group(2))
                print(f'toucher: cat /proc/mounts rc={mounts.group(1)} in {took:.2f} s')
                if took > PROMPT or mounts.group(1) != '0':
                    failures.append(f'cat /proc/mounts took {took:.2f} s, rc={mounts.group(1)}')
        checked = first('init-check ', r'init-check ([\d.]+)')
        if not checked:
            failures.append('init did not start its program from the root')
        else:
            # init's sleep puts it 1.5 s after the toucher's start.
            late = float(checked.group(1)) - start
            print(f'init: started a program from the root {late:.2f} s after the toucher\'s look (1.5 s of it a sleep)')
            if late > 1.5 + PROMPT:
                failures.append(f'init\'s program started {late:.2f} s after the toucher\'s look')
        served = first('touch served ', r'after (\d+) tries at ([\d.]+)')
        if served:
            print(f'toucher: ls /late answered after {served.group(1)} tries, at {float(served.group(2)):.2f} s')
        else:
            failures.append('/late never answered the toucher')
    if 'mount-stall: after ok' not in log:
        failures.append('/late was not usable once fsd served it')
    if finished is not True:
        failures.append(f'the guest did not finish: {finished}')
    if failures:
        raise SystemExit('FAIL: ' + '; '.join(failures) + f' (see {work / "serial.log"})')
    print('a mount without its server holds up only its caller: pass')

if __name__ == '__main__':
    main()
