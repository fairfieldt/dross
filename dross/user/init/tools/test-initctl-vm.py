#!/usr/bin/env python3
"""initctl in an AArch64 QEMU guest under HVF, with init's session end wedged on purpose (DRIVER-RESTART.md, "Init
control").

The guest starts powerd as a service with a model SMC (user/service-check/src/bin/initctl-fixture.rs, which
acknowledges a restart and does nothing), a service (service-check) and a native program, and a stand-in
`oscar-session`: a graphics owner that never answers init's drain. init's `reboot` line then ends the session with no
platform reset pending, so the drain fails and init's main thread waits for good, as hallow's did. A root script
started before that (a `start` line: a `check` would hold the main thread itself) waits for the wedge, then lists,
stops, restarts and kills the service (a crash: started again cold),
ends the native program, checks a non-root user is refused, and runs `initctl reset`.
It passes only if the guest then resets through that path (powerd asked, the model SMC acknowledging, the kernel
reset after 2 s, QEMU exiting) while the session end is still stuck. Build first, from dross/:
  python3 unix/build.py --arch aarch64       (the Unix root, with /usr/bin/initctl)
  sh aarch64/build.sh                        (the kernel image)
  cargo build --release --target aarch64-unknown-none -p init -p dross-unixd -p fsd -p powerd -p service-check \\
      --bin init --bin unixd --bin fsd --bin powerd --bin service-check --bin initctl-fixture
  cargo build --release --target aarch64-unknown-none -p virtiod --features native --bin virtiod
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
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

# The model SMC and powerd come first; the script starts before the session end, which it then waits out.
CONF = '''channel smcsystem
channel smcpower
channel smcready
channel powerready
native initctl-fixture %role=smc @smcsystem=restart @smcpower=power @smcready=ready
require smcready 5000 7265616479
service powerd @smcpower=smc @smcsystem=smc-system @powerready=ready @initctl-power=system/initctl
require powerready 5000 7265616479
native oscar-session %role=park
service service-check
native initctl-idle %role=park
start /bin/busybox sh /initctl-test.sh
sleep 3000
reboot
'''

# init's drain gives the session owner 40 s and 5 s more to exit before it keeps custody for good.
SCRIPT = '''say() { echo "initctl-test: $*"; }
say waiting for the session end to wedge
sleep 55
say uid=$(id -u)
ls -l /dev/initctl
initctl list; say list exit=$?
initctl stop service-check; say stop service exit=$?
sleep 8
initctl list; say list after stop exit=$?
initctl restart service-check; say restart service exit=$?
initctl kill service-check; say kill service exit=$?
initctl stop initctl-idle; say stop native exit=$?
initctl restart initctl-idle; say restart native exit=$?
initctl stop no-such-program; say stop missing exit=$?
initctl restart servce-check; say restart typo exit=$?
initctl list; say list after exit=$?
/usr/bin/as-nobody /usr/bin/initctl list; say nobody exit=$?
initctl frobnicate 2>/dev/null; say usage exit=$?
{reset}
sleep 60
say still running 60 s after the reset
'''

# How each case resets, and what it must log from the request to the kernel's reset, in order.
CASES = {
    # powerd asks the model SMC, which acknowledges and does nothing: the kernel resets 2 s later.
    'acknowledged': ('say resetting\ninitctl reset; say reset exit=$?', [
        'initctl: reset requested by pid', 'initctl: forced restart; not waiting for the session\'s end',
        'power: disks finished', 'initctl-fixture: model SMC acknowledged a restart',
        'powerd: forced Restart status=CommandAcknowledged', 'initctl: powerd Restart: Ok(CommandAcknowledged)',
        'initctl: still running 2 s after powerd accepted the restart', 'initctl: kernel restart',
        'aarch64: shutdown (success)']),
    # powerd stopped first (init keeps its channel open): no answer within 1.9 s, then the kernel.
    'no-powerd': ('initctl stop powerd; say stop powerd exit=$?\nsay resetting\ninitctl reset; say reset exit=$?', [
        'service powerd: stopping for initctl', 'initctl: Stop powerd: done', 'initctl: reset requested by pid',
        'power: disks finished', 'initctl: powerd Restart: Err(TimedOut)', 'initctl: kernel restart',
        'aarch64: shutdown (success)']),
    # Power off: powerd's forced power-off, then the kernel's exit (QEMU powers off).
    'power-off': ('say resetting\ninitctl reset --power-off; say reset exit=$?', [
        'initctl: power-off requested by pid', 'initctl: forced power-off', 'power: disks finished',
        'initctl-fixture: model SMC acknowledged a power-off', 'powerd: forced PowerOff status=CommandAcknowledged',
        'initctl: powerd PowerOff: Ok(CommandAcknowledged)', 'initctl: still running 2 s after powerd accepted the power-off',
        'initctl: kernel power-off', 'system: exit requested by init with code 0', 'aarch64: shutdown (success)']),
}

AS_NOBODY = r'''#include <stdio.h>
#include <unistd.h>
int main(int argc, char **argv) {
    (void)argc;
    if (setgid(65534) || setuid(65534)) { perror("as-nobody: setuid"); return 3; }
    execv(argv[1], argv + 1);
    perror("as-nobody: exec");
    return 4;
}
'''


class Wedged(guest.Guest):
    """A guest whose `checks FAILED` (the wedge) is expected: only panics fail it."""

    def check(self):
        for failure in [b'panic on cpu', b'panicked at', b'panic:']:
            if failure in self.output:
                raise RuntimeError(f'guest failed ({failure.decode()}); see {self.log}')


def listed(text, after, name):
    """The `initctl list` row for NAME in the first listing after marker AFTER: (kind, pid, state, starts, last)."""
    at = text.index(after)
    for line in text[at:].splitlines():
        # A row as the console shows it: `unixd: busybox:   3  service     123  running        1      -  service-check`.
        m = re.search(r'busybox:\s+(\d+)\s+(service|native|start)\s+(\d+)\s+(\w+)\s+(\d+)\s+(\S+)\s+(\S+)', line)
        if m and m.group(7) == name:
            return m.group(2), int(m.group(3)), m.group(4), int(m.group(5)), m.group(6)
    return None


def run(case, work):
    """One guest for CASE in WORK: the failures, empty when it passed."""
    work.mkdir(parents=True, exist_ok=False)
    reset, sequence = CASES[case]
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    with tarfile.open(rootfs) as archive:
        if 'usr/bin/initctl' not in archive.getnames():
            raise SystemExit('the Unix root has no usr/bin/initctl: run unix/build.py --arch aarch64')
    (work / 'as-nobody.c').write_text(AS_NOBODY)
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(work / 'as-nobody.c'), '-o', str(work / 'as-nobody')],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    script = SCRIPT.replace('{reset}', reset).encode()
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, data in [('initctl-test.sh', script), ('usr/bin/as-nobody', (work / 'as-nobody').read_bytes())]:
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    fixture = guest.NATIVE / 'initctl-fixture'
    modules = [('rootfs.tar', rootfs), ('powerd', guest.NATIVE / 'powerd'), ('service-check', guest.NATIVE / 'service-check'),
               ('initctl-fixture', fixture), ('oscar-session', fixture), ('initctl-idle', fixture)]
    machine = Wedged(work, CONF, modules=modules, rootfs=False)
    started = time.monotonic()
    wedged = None
    try:
        machine.wait_for(b'checks FAILED: native graphics did not drain; custody retained', 120)
        wedged = time.monotonic() - started
        deadline = time.monotonic() + 150
        while machine.child.poll() is None and time.monotonic() < deadline:
            machine.check()
            time.sleep(.1)
        exited = machine.child.poll()
    finally:
        machine.close()
    log = machine.output.decode(errors='replace')
    failures = []

    def need(marker, after=0):
        at = log.find(marker, after)
        if at < 0:
            failures.append(f'missing {marker!r}' + (' after the previous step' if after else ''))
        return at
    wedge = need('checks FAILED: native graphics did not drain; custody retained')
    need('graphics shutdown: oscar-session did not prove checked drain and normal exit; custody retained')
    need('initctl-test: uid=0')
    if '/dev/initctl' not in log or not re.search(r'c[rw-]{9}\s+\d+\s+(root|0)\s', log):
        failures.append('/dev/initctl is not a root-owned device node in ls -l')
    for name, kind in [('service-check', 'service'), ('powerd', 'service'), ('initctl-idle', 'native'),
                       ('oscar-session', 'native'), ('initctl-fixture', 'native'), ('busybox', 'start')]:
        row = listed(log, 'initctl-test: uid=0', name) if 'initctl-test: uid=0' in log else None
        if not row or row[0] != kind or row[2] != 'running' or row[1] == 0:
            failures.append(f'first list: {name} {row}, expected a running {kind}')
    need('initctl: Stop service-check requested by pid')
    need('service service-check: stopping for initctl')
    need('service-check: stopped, handing over')
    need('initctl: Stop service-check: done')
    need('initctl-test: stop service exit=0')
    row = listed(log, 'initctl-test: stop service exit=', 'service-check') if 'initctl-test: stop service exit=' in log else None
    if not row or row[2] != 'stopped' or row[3] != 1:
        failures.append(f'after stop and 8 s: service-check {row}, expected stopped after 1 start')
    need('initctl-test: restart service exit=0')
    started_again = need('service-check: start 2, handoff "from start 1" with 1 handles, page intact')
    if 0 <= started_again and 'service-check: start 2' in log[:log.index('initctl: Restart service-check requested')]:
        failures.append('service-check started again before initctl restart')
    need('service service-check: ended for initctl with no stop request, as a crash')
    need('initctl-test: kill service exit=0')
    need('service-check: start 3, no handoff')
    need('initctl-test: stop native exit=0')
    need('initctl-test: restart native exit=1')
    need("initctl: cannot restart 'initctl-idle': not a service")
    need('initctl-test: stop missing exit=1')
    need("initctl: cannot stop 'no-such-program': no such program. Run 'initctl list'")
    need("initctl: cannot restart 'servce-check': no such service. Did you mean 'service-check'?")
    need('initctl-test: restart typo exit=1')
    for name, kind, state in [('service-check', 'service', 'running'), ('initctl-idle', 'native', 'exited')]:
        row = listed(log, 'initctl-test: stop missing exit=', name) if 'initctl-test: stop missing exit=' in log else None
        if not row or row[0] != kind or row[2] != state:
            failures.append(f'last list: {name} {row}, expected {state}')
    row = listed(log, 'initctl-test: stop missing exit=', 'service-check') if 'initctl-test: stop missing exit=' in log else None
    if row and (row[3] != 3 or row[4] != '-9'):
        failures.append(f'last list: service-check {row}, expected start 3 after the kill (-9)')
    need('/dev/initctl: Permission denied')
    need('initctl-test: nobody exit=1')
    need('initctl-test: usage exit=2')
    # The reset's steps in order, after the session end wedged.
    at = wedge
    for marker in sequence:
        found = need(marker, max(at, 0))
        at = found if found >= 0 else at
    if case != 'no-powerd' and 'initctl-fixture: model SMC acknowledged' not in log:
        failures.append('powerd never asked the model SMC')
    if case == 'no-powerd' and 'model SMC acknowledged' in log:
        failures.append('a stopped powerd still asked the model SMC')
    if 'initctl-test: still running 60 s after the reset' in log:
        failures.append('the guest kept running after initctl reset')
    # init's main thread stays in the session end: nothing it would print after the drain.
    if 0 <= wedge and 'all checks passed' in log[wedge:]:
        failures.append('init\'s main thread left the wedged session end')
    if exited is None:
        failures.append('QEMU was still running 150 s after the wedge')
    print(f'{case}: wedged after {wedged:.0f} s; QEMU exit status {exited}; log {machine.log}', flush=True)
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundles and the guest logs')
    parser.add_argument('--case', choices=CASES, action='append', help='run only these cases (default: all)')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    failed = []
    for case in args.case or CASES:
        failures = run(case, work / case)
        print(f'{case}: ' + ('pass' if not failures else 'FAIL: ' + '; '.join(failures)), flush=True)
        if failures:
            failed.append(case)
    if failed:
        raise SystemExit(f'initctl: {len(failed)} case(s) failed: {", ".join(failed)}')
    print('initctl list, stop, restart, kill, native end and forced reset under a wedged session end: pass')


if __name__ == '__main__':
    main()
