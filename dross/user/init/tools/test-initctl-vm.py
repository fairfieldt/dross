#!/usr/bin/env python3
"""initctl in an AArch64 QEMU guest under HVF, with init's session end wedged on purpose (DRIVER-RESTART.md, "Init
control").

The guest starts powerd as a service with a model SMC (user/service-check/src/bin/initctl-fixture.rs, which
acknowledges a restart and does nothing), a service (service-check) and a native program, and a stand-in
`oscar-session`: a graphics owner that never answers init's drain. init's `reboot` line then ends the session with no
platform reset pending, so the drain fails and init's main thread waits for good, as hallow's did. A root script
started before that (a `start` line: a `check` would hold the main thread itself) waits for the wedge, then lists,
stops and restarts the service, ends the native program, checks a non-root user is refused, and runs `initctl reset`.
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
SCRIPT = b'''say() { echo "initctl-test: $*"; }
say waiting for the session end to wedge
sleep 55
say uid=$(id -u)
ls -l /dev/initctl
initctl list; say list exit=$?
initctl stop service-check; say stop service exit=$?
sleep 8
initctl list; say list after stop exit=$?
initctl restart service-check; say restart service exit=$?
initctl stop initctl-idle; say stop native exit=$?
initctl restart initctl-idle; say restart native exit=$?
initctl stop no-such-program; say stop missing exit=$?
initctl list; say list after exit=$?
/usr/bin/as-nobody /usr/bin/initctl list; say nobody exit=$?
initctl frobnicate 2>/dev/null; say usage exit=$?
say resetting
initctl reset; say reset exit=$?
sleep 60
say still running 60 s after the reset
'''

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
        m = re.match(r'\s*(\d+)\s+(\w+)\s+(\d+)\s+(\w+)\s+(\d+)\s+(\S+)\s+(\S+)', line)
        if m and m.group(7) == name:
            return m.group(2), int(m.group(3)), m.group(4), int(m.group(5)), m.group(6)
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle and the guest log')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    with tarfile.open(rootfs) as archive:
        if 'usr/bin/initctl' not in archive.getnames():
            raise SystemExit('the Unix root has no usr/bin/initctl: run unix/build.py --arch aarch64')
    (work / 'as-nobody.c').write_text(AS_NOBODY)
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(work / 'as-nobody.c'), '-o', str(work / 'as-nobody')],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, data in [('initctl-test.sh', SCRIPT), ('usr/bin/as-nobody', (work / 'as-nobody').read_bytes())]:
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    fixture = guest.NATIVE / 'initctl-fixture'
    modules = [('rootfs.tar', rootfs), ('powerd', guest.NATIVE / 'powerd'), ('service-check', guest.NATIVE / 'service-check'),
               ('initctl-fixture', fixture), ('oscar-session', fixture), ('initctl-idle', fixture)]
    machine = Wedged(work, CONF, modules=modules, rootfs=False)
    started = time.monotonic()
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

    def need(marker):
        if marker not in log:
            failures.append(f'missing {marker!r}')
            return -1
        return log.index(marker)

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
    need('initctl-test: stop native exit=0')
    need('initctl-test: restart native exit=1')
    need('initctl: not a service')
    need('initctl-test: stop missing exit=1')
    need('initctl: no such program')
    for name, kind, state in [('service-check', 'service', 'running'), ('initctl-idle', 'native', 'exited')]:
        row = listed(log, 'initctl-test: stop missing exit=', name) if 'initctl-test: stop missing exit=' in log else None
        if not row or row[0] != kind or row[2] != state:
            failures.append(f'last list: {name} {row}, expected {state}')
    row = listed(log, 'initctl-test: stop missing exit=', 'service-check') if 'initctl-test: stop missing exit=' in log else None
    if row and (row[3] != 2 or row[4] != '0'):
        failures.append(f'last list: service-check {row}, expected start 2 after an exit of 0')
    need('/dev/initctl: Permission denied')
    need('initctl-test: nobody exit=1')
    need('initctl-test: usage exit=2')
    order = [need(m) for m in ['initctl: reset requested by pid', 'initctl: forced restart; not waiting for the session\'s end',
                               'initctl: disks finished', 'initctl-fixture: model SMC acknowledged a restart',
                               'powerd: forced Restart status=CommandAcknowledged',
                               'initctl: powerd Restart: Ok(CommandAcknowledged)',
                               'initctl: still running 2 s after powerd accepted the restart', 'initctl: kernel restart']]
    if all(at >= 0 for at in order) and order[0] < wedge:
        failures.append('the reset came before the session end wedged')
    if all(at >= 0 for at in order) and 'aarch64: shutdown (success)' not in log[order[-1]:]:
        failures.append('no kernel reset after initctl: kernel restart')
    if 'initctl-test: still running 60 s after the reset' in log:
        failures.append('the guest kept running after initctl reset')
    # init's main thread stays in the session end: nothing it would print after the drain.
    if 0 <= wedge and ('all checks passed' in log[wedge:] or 'system: exit requested by init' in log[wedge:]):
        failures.append('init\'s main thread left the wedged session end')
    if exited is None:
        failures.append('QEMU was still running 150 s after the wedge')
    print(f'wedged after {wedged:.0f} s; QEMU exit status {exited}; log {machine.log}')
    if failures:
        raise SystemExit('initctl: FAIL: ' + '; '.join(failures))
    print('initctl list, stop, restart, native end and forced reset under a wedged session end: pass')


if __name__ == '__main__':
    main()
