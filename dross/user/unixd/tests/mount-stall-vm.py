#!/usr/bin/env python3
"""Check that a mount whose server doesn't answer holds up nobody but its callers, in AArch64 QEMU guests under HVF.

Two boots. In each one shell lists / four times a second, init starts programs from the root, and each prints the
guest's uptime around what it does; all of that must keep its pace.
  late: init.conf's `mount late /late` comes long before the fsd that serves it. A shell looks into /late, reads
        /proc/mounts and retries until /late answers; `ls /` looks at /late too. The looks into /late must fail at
        once while nothing serves it, and /late must work once fsd does.
  hung: `mount hung /mnt/hung` is served by hung-fs (user/service-check/src/bin/hung-fs.rs), which answers its first
        request and never another. Two shells look into /mnt/hung: they, and only they, wait.
  root: the same, mounted right under / (as /system and /disk are; #296: a hung apple-ans held up SSH logins). One
        shell is stuck listing /hung; meanwhile `ls /`, which looks at /hung, keeps its pace, and `stat /hung` (the
        mount point) answers at once from what it was mounted with.
  race: as lookups no longer hold the namespace while fsd answers, shells rename, create, remove and list names in one
        directory of an fsd mount at once. None of their calls may fail, and at the end the directory must list what
        is on the disk.
Build first, from dross/:
  sh aarch64/build.sh virtio
  cargo build --release --target aarch64-unknown-none -p service-check --bin hung-fs
  python3 unix/build.py --arch aarch64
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

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

SBIN = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))

# Seconds. A lookup that waits for the late server takes until fsd starts, 8 s or more after the toucher's look;
# without a stall each takes milliseconds.
PROMPT = 1.0
# Between two of the lister's rounds, which sleep a quarter of a second each.
GAP = 2.0

NOW = 'read now rest < /proc/uptime\n'
ROUNDS = 150


def racer(name, body):
    """A loop of `body`, which must not fail, ending with a mark that it is done."""
    return (f'i=0\nwhile [ $i -lt {ROUNDS} ]; do\n{body}    i=$((i + 1))\ndone\n'
            f'echo "mount-stall: race {name} done"\ntouch /tmp/race-{name}\n')


def must(command):
    return f'    {command} || echo "mount-stall: race-err $i {command}"\n'


RACERS = {
    # A name moved back and forth.
    'mv': must('mv /data/r/a /data/r/b') + must('mv /data/r/b /data/r/a'),
    # Files made and removed.
    'new': must('touch /data/r/n$i') + must('rm /data/r/n$i'),
    # A directory with a file in it, made, moved and removed.
    'dir': (must('mkdir /data/r/d$i') + must('touch /data/r/d$i/f') + must('mv /data/r/d$i /data/r/e$i')
            + must('rm /data/r/e$i/f') + must('rmdir /data/r/e$i')),
    # Two that move, make and remove the same names: these fail when the other got there first, and the directory
    # must still list what the disk holds.
    'clash1': '    mv /data/r/c /data/r/c2 2>/dev/null\n    touch /data/r/c\n    rm -f /data/r/c3\n',
    'clash2': '    mv /data/r/c /data/r/c3 2>/dev/null\n    mv /data/r/c2 /data/r/c 2>/dev/null\n    rm -f /data/r/c2\n',
    # Listings and lookups of the same names meanwhile; these may miss a name, but not fail otherwise.
    'ls': '    ls -l /data/r > /dev/null 2>&1\n    ls /data/r/a /data/r/b > /dev/null 2>&1\n    ls /data/r/d* > /dev/null 2>&1\n',
}
# `wait` ends init's early pass, so what follows runs in order.
BEGIN = 'send go go\nwait go 5000\nstart /bin/busybox sh /lister.sh\nsleep 1500\n'
END = 'check /bin/busybox 0 sh /stop-lister.sh\nsleep 1000\nreboot\n'
CONFS = {
    'late': ('channel disk\nchannel fsready\nchannel go\nmount late /late\n' + guest.VIRTIOD.format(extra='@disk=disk')
             + BEGIN + 'start /bin/busybox sh /toucher.sh\nsleep 1500\n'
             # init's own lookup of a program on the root, while /late has no server.
             + 'check /bin/busybox 0 sh /init-check.sh\nsleep 6000\n'
             + 'native fsd @disk=block @late=service @fsready=ready %writable=1\n'
             + 'require fsready 60000 7265616479\ncheck /bin/busybox 0 sh /ready.sh\n'
             + 'sleep 1500\ncheck /bin/busybox 0 sh /after.sh\n' + END),
    # Below a directory of the root, so that `ls /`, which looks at each name in /, isn't one of its callers.
    'hung': ('channel go\nmount hung /mnt/hung\nnative hung-fs @hung=service\n'
             + BEGIN + 'start /bin/busybox sh /hung-toucher.sh first ls\nsleep 1000\n'
             + 'start /bin/busybox sh /hung-toucher.sh second stat /x\nsleep 1500\n'
             + 'check /bin/busybox 0 sh /init-check.sh\nsleep 4000\n' + END),
    # Right under /: `ls /` looks at /hung, as it looks at /system on hallow.
    'root': ('channel go\nmount hung /hung\nnative hung-fs @hung=service\n'
             + BEGIN + 'start /bin/busybox sh /root-toucher.sh\nsleep 1500\n'
             + 'check /bin/busybox 0 sh /root-stat.sh\n'
             + 'check /bin/busybox 0 sh /init-check.sh\nsleep 4000\n' + END),
    'race': ('channel disk\nchannel fsready\nmount data /data\n' + guest.VIRTIOD.format(extra='@disk=disk')
             + 'native fsd @disk=block @data=service @fsready=ready %writable=1\n'
             + 'require fsready 60000 7265616479\ncheck /bin/busybox 0 sh /race-setup.sh\n'
             + ''.join(f'start /bin/busybox sh /race-{name}.sh\n' for name in RACERS)
             + 'check /bin/busybox 0 sh /race-end.sh\nsleep 1000\nreboot\n'),
}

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
    'race-setup.sh': 'mkdir /data/r && touch /data/r/a /data/r/keep\n',
    **{f'race-{name}.sh': racer(name, body) for name, body in RACERS.items()},
    'race-end.sh': (''.join(f'until [ -e /tmp/race-{name} ]; do sleep 0.2; done\n' for name in RACERS)
                    + 'for name in $(ls -a /data/r); do echo "mount-stall: final $name"; '
                    'stat /data/r/$name > /dev/null || echo "mount-stall: race-err final $name"; done\n'),
    'hung-toucher.sh': (NOW + 'echo "mount-stall: hung $1 start $now"\n$2 /mnt/hung$3 > /dev/null 2>&1; rc=$?\n' + NOW
                        + 'echo "mount-stall: hung $1 done rc=$rc $now"\n'),
    'root-toucher.sh': (NOW + 'echo "mount-stall: hung first start $now"\nls /hung > /dev/null 2>&1; rc=$?\n' + NOW
                        + 'echo "mount-stall: hung first done rc=$rc $now"\n'),
    'root-stat.sh': (NOW + 'echo "mount-stall: root stat start $now"\nstat /hung > /dev/null; rc=$?\n' + NOW
                     + 'echo "mount-stall: root stat done rc=$rc $now"\n'),
}


def number(line, label):
    match = re.search(label, line)
    if not match:
        raise SystemExit(f'cannot read {label!r} from {line!r}')
    return match


def boot(work, case):
    """Runs one boot; returns the guest's log, as text, and whether it finished (or why not)."""
    work.mkdir(parents=True, exist_ok=False)
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, text in SCRIPTS.items():
            data = text.encode()
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    modules = [('rootfs.tar', rootfs)]
    disk = None
    if case == 'late':
        disk = work / 'disk.img'
        (work / 'disk-root').mkdir()
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(disk), '64', str(work / 'disk-root')],
                       check=True, stdout=subprocess.DEVNULL)
    elif case == 'race':
        disk = work / 'disk.img'
        (work / 'disk-root').mkdir()
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(disk), '64', str(work / 'disk-root')],
                       check=True, stdout=subprocess.DEVNULL)
    else:
        modules.append(('hung-fs', guest.NATIVE / 'hung-fs'))
    machine = guest.Guest(work, CONFS[case], disk=disk, modules=modules, rootfs=False)
    finished = None
    try:
        machine.finish(120)
        finished = True
    except RuntimeError as error:
        finished = error
    finally:
        machine.close()
        shutil.copy(machine.log, work / 'serial.log')
    if disk and case == 'race':
        # What the disk holds in the directory, as fsd left it.
        listing = subprocess.run([str(SBIN / 'debugfs'), '-R', 'ls -p /r', str(disk)], capture_output=True, text=True)
        (work / 'disk-listing.txt').write_text(listing.stdout)
    return machine.output.decode(errors='replace').replace('\r', ''), finished


def lister(lines, failures):
    """Checks the lister's rounds of `ls /`, each (start, end) in the guest's uptime."""
    rounds = [tuple(map(float, number(line, r'list \d+ ([\d.]+) ([\d.]+)').groups()))
              for line in lines if line.startswith('mount-stall: list ')]
    print(f'lister: {len(rounds)} rounds of ls /, longest {max((b - a for a, b in rounds), default=0):.2f} s, longest '
          f'gap between rounds {max((b - a for (a, _), (b, _) in zip(rounds, rounds[1:])), default=0):.2f} s')
    failures += [f'ls / took {b - a:.2f} s from {a:.2f} s' for a, b in rounds if b - a > PROMPT][:5]
    failures += [f'no ls / from {a:.2f} to {b:.2f} s' for (a, _), (b, _) in zip(rounds, rounds[1:]) if b - a > GAP][:5]
    return rounds


def first(lines, prefix, pattern):
    found = [line for line in lines if line.startswith('mount-stall: ' + prefix)]
    return number(found[0], pattern) if found else None


def init_check(lines, failures, start, scheduled):
    checked = first(lines, 'init-check ', r'init-check ([\d.]+)')
    if not checked:
        failures.append('init did not start its program from the root')
        return
    late = float(checked.group(1)) - start
    print(f'init: started a program from the root {late:.2f} s after the first look ({scheduled} s of it sleeps)')
    if late > scheduled + PROMPT:
        failures.append(f'init\'s program started {late:.2f} s after the first look')


def check_late(log, lines, failures):
    ready = first(lines, 'ready ', r'ready ([\d.]+)')
    ready = float(ready.group(1)) if ready else None
    rounds = lister(lines, failures)
    # While /late had no server: from the lister's first round until fsd said it was ready.
    during = [r for r in rounds if ready is None or r[0] < ready]
    print(f'lister: {len(during)} rounds before /late had a server'
          + (f' (at {ready:.2f} s)' if ready else ' (it never had one)'))
    if len(during) < 4:
        failures.append(f'only {len(during)} listings of / before /late had a server')
    touch = first(lines, 'touch start ', r'start ([\d.]+)')
    if not touch:
        failures.append('init could not start the toucher')
    else:
        start = float(touch.group(1))
        looked = first(lines, 'touch ls ', r'rc=(\d+) ([\d.]+) ?(.*)')
        if not looked:
            failures.append('the toucher\'s look into /late never returned')
        else:
            took = float(looked.group(2)) - start
            print(f'toucher: ls /late at {start:.2f} s returned rc={looked.group(1)} in {took:.2f} s: '
                  f'{looked.group(3)!r}')
            if took > PROMPT or looked.group(1) == '0':
                failures.append(f'ls /late without a server took {took:.2f} s, rc={looked.group(1)}')
            mounts = first(lines, 'touch mounts ', r'rc=(\d+) ([\d.]+)')
            if not mounts:
                failures.append('reading /proc/mounts never returned')
            else:
                took = float(mounts.group(2)) - float(looked.group(2))
                print(f'toucher: cat /proc/mounts rc={mounts.group(1)} in {took:.2f} s')
                if took > PROMPT or mounts.group(1) != '0':
                    failures.append(f'cat /proc/mounts took {took:.2f} s, rc={mounts.group(1)}')
        # init's sleep puts it 1.5 s after the toucher's start.
        init_check(lines, failures, start, 1.5)
        served = first(lines, 'touch served ', r'after (\d+) tries at ([\d.]+)')
        if served:
            print(f'toucher: ls /late answered after {served.group(1)} tries, at {float(served.group(2)):.2f} s')
        else:
            failures.append('/late never answered the toucher')
    if 'mount-stall: after ok' not in log:
        failures.append('/late was not usable once fsd served it')


def check_race(log, lines, failures, work):
    errors = [line for line in lines if line.startswith('mount-stall: race-err')]
    done = [name for name in RACERS if f'mount-stall: race {name} done' in log]
    print(f'race: {len(done)} of {len(RACERS)} racers finished {ROUNDS} rounds, {len(errors)} failed calls')
    failures += errors[:10]
    if len(done) != len(RACERS):
        failures.append(f'racers not finished: {sorted(set(RACERS) - set(done))}')
    listed = {line.split(' ', 2)[2] for line in lines if line.startswith('mount-stall: final ')} - {'.', '..'}
    listing = work / 'disk-listing.txt'
    disk = set()
    if listing.exists():
        # Inode 0: a removed entry that ext4 keeps as the first in its block.
        disk = {fields[5] for fields in (line.split('/') for line in listing.read_text().splitlines())
                if len(fields) > 6 and fields[1] != '0' and fields[5] not in ('.', '..')}
    print(f'race: unixd lists {sorted(listed)}; the disk holds {sorted(disk)}')
    if listed != disk or not {'a', 'keep'} <= listed <= {'a', 'keep', 'c', 'c2', 'c3'}:
        failures.append(f'the directory lists {sorted(listed)}, the disk holds {sorted(disk)}, '
                        'expected a, keep and what is left of c, c2, c3')


def check_hung(log, lines, failures):
    answered = re.search(r'hung-fs: answered request (\d+)', log)
    ignored = re.findall(r'hung-fs: request (\d+) \(\d+ bytes\) not answered', log)
    print(f'hung-fs: answered request {answered.group(1) if answered else "none"}, then left {len(ignored)} unanswered')
    if not answered or not ignored:
        failures.append('hung-fs did not answer once and then hold requests')
    rounds = lister(lines, failures)
    starts = {name: first(lines, f'hung {name} start ', r'start ([\d.]+)') for name in ('first', 'second')}
    if not starts['first']:
        failures.append('init could not start the first caller of /mnt/hung')
        return
    start = float(starts['first'].group(1))
    print(f'first caller: ls /mnt/hung at {start:.2f} s')
    if not starts['second']:
        failures.append('init could not start the second caller of /mnt/hung')
    else:
        print(f'second caller: stat /mnt/hung at {float(starts["second"].group(1)):.2f} s')
    for name in ('first', 'second'):
        done = first(lines, f'hung {name} done ', r'rc=(\d+) ([\d.]+)')
        if done:
            failures.append(f'the {name} caller of the hung mount returned (rc={done.group(1)}) at {done.group(2)} s')
        else:
            print(f'{name} caller: still waiting for hung-fs, as it should')
    after = [r for r in rounds if r[0] > start]
    print(f'lister: {len(after)} rounds after the first look into /mnt/hung')
    # The lister runs from 1.5 s before the first look until init stops it 6.5 s after.
    if len(after) < 16:
        failures.append(f'only {len(after)} listings of / after the first look into /mnt/hung')
    # init's sleeps put its program 2.5 s after the first look.
    init_check(lines, failures, start, 2.5)


def check_root(log, lines, failures):
    """The mount right under /: its one caller waits, `ls /` keeps pace, and a stat of the mount point answers."""
    answered = re.search(r'hung-fs: answered request (\d+)', log)
    ignored = re.findall(r'hung-fs: request (\d+) \(\d+ bytes\) not answered', log)
    print(f'hung-fs: answered request {answered.group(1) if answered else "none"}, then left {len(ignored)} unanswered')
    if not answered or not ignored:
        failures.append('hung-fs did not answer once and then hold requests')
    rounds = lister(lines, failures)
    start = first(lines, 'hung first start ', r'start ([\d.]+)')
    if not start:
        failures.append('init could not start the caller of /hung')
        return
    start = float(start.group(1))
    if first(lines, 'hung first done ', r'rc=(\d+)'):
        failures.append('the caller listing the hung mount returned')
    stat = first(lines, 'root stat done ', r'rc=(\d+) ([\d.]+)')
    began = first(lines, 'root stat start ', r'start ([\d.]+)')
    if not stat or not began:
        failures.append('stat /hung never answered')
    else:
        took = float(stat.group(2)) - float(began.group(1))
        print(f'stat /hung: rc={stat.group(1)} in {took:.2f} s, with ls /hung stuck')
        if stat.group(1) != '0' or took > PROMPT:
            failures.append(f'stat /hung: rc={stat.group(1)} in {took:.2f} s')
    after = [r for r in rounds if r[0] > start]
    print(f'lister: {len(after)} rounds of ls / after the caller got stuck in /hung')
    if len(after) < 16:
        failures.append(f'only {len(after)} listings of / after the first look into /hung')
    init_check(lines, failures, start, 1.5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for each boot\'s bundle and log')
    parser.add_argument('--case', choices=[*CONFS, 'all'], default='all')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    failed = []
    for case in CONFS if args.case == 'all' else [args.case]:
        print(f'{case}:', flush=True)
        log, finished = boot(work / case, case)
        lines = [line[line.index('mount-stall: '):] for line in log.splitlines() if 'mount-stall: ' in line]
        failures = [f'init: {line.strip()}' for line in log.splitlines() if 'init.conf: no file' in line]
        if case == 'race':
            check_race(log, lines, failures, work / case)
        else:
            {'late': check_late, 'hung': check_hung, 'root': check_root}[case](log, lines, failures)
        if 'init: all checks passed' not in log:
            failures.append('init did not pass its checks')
        if finished is not True:
            failures.append(f'the guest did not finish: {finished}')
        if failures:
            print(f'{case}: FAIL: ' + '; '.join(failures) + f' (see {work / case / "serial.log"})', flush=True)
            failed.append(case)
        else:
            print(f'{case}: pass', flush=True)
    if failed:
        raise SystemExit(f'FAIL: {", ".join(failed)}')
    print('a mount whose server doesn\'t answer holds up only its callers: pass')

if __name__ == '__main__':
    main()
