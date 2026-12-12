#!/usr/bin/env python3
"""Tests acpid on the 32-bit kernel in QEMU's PC (`%machine=pc`), whose firmware has ACPI with a fixed power button
and an SCI on line 9, and no embedded controller: the power button through QMP, the SCI on a line an active PCI
device shares, two restarts running, and every PCI configuration access of the AML going through pcid.

  test-qemu.py HOST DIR                on a machine without KVM: builds, copies to DIR on HOST, runs there, fetches the logs
  test-qemu.py run DIR STAMP           on HOST, in DIR: what the line above runs
  ACCEL=tcg test-qemu.py HOST DIR      QEMU's own Pentium, which faults on any instruction a Pentium lacks

One boot of a bundle (i586/build.sh) on a Pentium with 112 MB, as i586/run-qemu.sh does, with QEMU's `edu` device in
slot 4 (QEMU turns slot 4's pin A into PIRQD). acpid's `%link=\\_SB.LNKD:9` routes PIRQD to line 9 through the link's _SRS, a write
pcid makes for it, and writes 9 into the device's Interrupt Line register; acpi-check (src/bin/acpi-check.rs) then
drives the device through pcid and answers it on line 9 from a `gsi` grant, as every PCI driver on the VAIO does, and reads acpid's `events`. The run fails at the first thing
that doesn't happen as it should. Logs land in target/i586/acpi/: the boot's serial log, named for KVM or TCG and the
time, and the verdicts.
"""
import json
import os
import re
import shlex
import socket
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
OUT = DROSS / 'target/i586/acpi'
BUNDLE = 'acpi'
RELEASE = DROSS / 'target/i586-unknown-none/release'
CONF = r'''channel acpi-events
channel ctl
initctl ctl
ioport acpi-pm 0x600 0x40
ioport acpi-gpe 0xafe0 4
ioport acpi-smi 0xb2 1
ioport acpi-cpuhp 0xaf00 0x0c
physical acpi-hpet 0xfed00000 0x1000
gsi acpi-sci 9 1
gsi edu-line 9 1
ioport com2 0x2f8 8
service acpid @acpi=firmware @acpi-pm=ports/0x600/0x40 @acpi-gpe=ports/0xafe0/4 @acpi-smi=ports/0xb2/1 @acpi-cpuhp=ports/0xaf00/0x0c @acpi-hpet=region/0xfed00000/0x1000 @acpi-sci=sci @acpi-events=events %machine=pc %pci=firmware %link=\_SB.LNKD:9
native-check acpi-check 0 @acpi-events=events @ctl=initctl @com2=serial @edu-line=line
reboot
'''
# What QEMU's exit status is when init reports every check passed (run-qemu.sh).
PASSED = 33
FAILURES = re.compile(r'panic|FAIL|still asked after its owners|refused the firmware|IO (read|write) denied|missing scoped mapping|'
                      r'NOT all off|uACPI\[[12]\]|a record powerd would refuse|not bound|initialization failed')


class Failure(Exception):
    pass


class Guest:
    """One boot of the bundle in QEMU, with its serial log, QMP and the second serial port that carries orders."""

    def __init__(self, directory, accel, stamp):
        self.slow = 6 if accel == 'tcg' else 1
        self.log = directory / f'pc-{accel}-{stamp}.serial.log'
        qmp, orders = directory / 'pc.qmp', directory / 'pc.orders'
        for path in (qmp, orders):
            path.unlink(missing_ok=True)
        self.process = subprocess.Popen(
            ['timeout', str(300 * self.slow), 'qemu-system-i386', '-machine', f'pc,accel={accel}', '-cpu', 'pentium', '-m', '112',
             '-display', 'none', '-serial', f'file:{self.log}', '-chardev', f'socket,id=orders,path={orders},server=on,wait=off',
             '-serial', 'chardev:orders', '-qmp', f'unix:{qmp},server=on,wait=off', '-no-reboot', '-nic', 'none',
             '-device', 'edu,addr=4', '-device', 'isa-debug-exit,iobase=0xf4,iosize=0x04',
             '-kernel', f'{BUNDLE}.kernel', '-initrd', f'{BUNDLE}.bundle'],
            cwd=directory)
        self.qmp = self.connect(qmp)
        self.qmp_file = self.qmp.makefile('rwb')
        self.reply()
        self.execute('qmp_capabilities')
        self.orders = self.connect(orders)
        self.mark = 0

    def connect(self, path):
        end = time.monotonic() + 10
        while True:
            try:
                connection = socket.socket(socket.AF_UNIX)
                connection.connect(str(path))
                return connection
            except OSError:
                connection.close()
                if time.monotonic() > end or self.process.poll() is not None:
                    raise Failure(f'QEMU made no socket {path.name}')
                time.sleep(0.05)

    def reply(self):
        line = self.qmp_file.readline()
        if not line:
            raise Failure('QMP closed')
        return json.loads(line)

    def execute(self, command, **arguments):
        self.qmp_file.write(json.dumps({'execute': command, **({'arguments': arguments} if arguments else {})}).encode() + b'\n')
        self.qmp_file.flush()
        while True:
            reply = self.reply()
            if 'return' in reply:
                return reply['return']
            if 'error' in reply:
                raise Failure(f'QMP {command}: {reply["error"]}')

    def order(self, letter):
        self.orders.sendall(letter.encode())

    def text(self):
        try:
            text = self.log.read_bytes().decode(errors='replace').replace('\r', '')
        except FileNotFoundError:
            return ''
        # A program's own `NAME: ` before the line its runtime prefixes with the same name.
        text = re.sub(r'^(acpid|pcid): \1: ', r'\1: ', text[:text.rfind('\n') + 1], flags=re.M)
        return text

    def now(self):
        return len(self.text())

    def wait(self, pattern, seconds=10, since=None):
        """Waits for a line matching `pattern` after the last one waited for (or after `since`)."""
        end = time.monotonic() + seconds * self.slow
        compiled = re.compile(pattern, re.M)
        while True:
            found = compiled.search(self.text(), self.mark if since is None else since)
            if found:
                self.mark = found.end()
                return found
            if self.process.poll() is not None:
                raise Failure(f'QEMU exited with {self.process.returncode} before `{pattern}`')
            if time.monotonic() > end:
                raise Failure(f'no `{pattern}` within {seconds * self.slow} s')
            time.sleep(0.02)

    def lines(self, pattern, since=0):
        return re.compile(pattern, re.M).findall(self.text()[since:])

    def press(self, label):
        """The power button through QMP: acpid must put a press and a release on `events`."""
        start = self.now()
        self.execute('system_powerdown')
        self.wait(r'^acpid: power button$', 10, since=start)
        self.wait(r'^acpi-check: power button pressed$', 5, since=start)
        self.wait(r'^acpi-check: power button released$', 5, since=start)
        return f'{label}: the power button reached the events channel as a press and a release'

    def restart(self, run):
        start = self.now()
        self.order('r')
        stopped = self.wait(rf'^acpid: stopped \(run {run - 1}\): GPEs and fixed events off and clear, ACPI mode left on; '
                            r'(\d+) PCI configuration reads and (\d+) writes, all through pcid$', 20, since=start)
        self.wait(r'^acpid: SCI line 9 let go after (\d+) interrupts, (\d+) of them with an ACPI event$', 5, since=start)
        self.wait(r'^acpid: ACPI mode was already on$', 20, since=start)
        self.wait(rf'^acpid: firmware ready \(run {run}\)', 20, since=start)
        self.wait(r'^acpi-check: order r: init answered 0$', 20, since=start)
        return stopped

    def finish(self):
        self.order('q')
        self.wait(r'^init: all checks passed$', 20)
        try:
            status = self.process.wait(30 * self.slow)
        except subprocess.TimeoutExpired:
            raise Failure('QEMU did not exit after init passed')
        if status != PASSED:
            raise Failure(f'QEMU exited with {status}, not {PASSED}')

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            self.process.wait()
        self.qmp.close()
        self.orders.close()


def case_pc(guest, say):
    guest.wait(r'^acpid: SCI on line 9, level-triggered, shared with whatever else is on it$', 30, since=0)
    guest.wait(r'^acpid: ACPI mode entered through the FADT\'s SMI command$', 20, since=0)
    link = guest.wait(r'^acpid: link \\_SB\.LNKD set to line 9 through its _SRS.*$', 20, since=0)
    routed = guest.wait(r'^pcid: firmware writes 00:01\.0 0x63/1 = 0x9 \((\d+) reads so far\)$', 5, since=0)
    ready = guest.wait(r'^acpid: firmware ready \(run 1\): (\d+) PCI configuration reads and (\d+) writes so far, all through pcid$', 30, since=0)
    guest.wait(r'^acpi-check: ready$', 10, since=0)
    say(f'started: SCI bound level on line 9, ACPI mode entered, {link[0][len("acpid: "):]}; pcid made the write to '
        f'00:01.0 0x63 after {routed[1]} reads; {ready[1]} reads and {ready[2]} writes by the time acpid was ready')
    say(guest.press('idle'))

    start = guest.now()
    guest.order('e')
    guest.wait(r'^acpi-check: edu on$', 10, since=start)
    for n in range(3):
        say(guest.press(f'with the edu device asking every millisecond on line 9 ({n + 1})'))
        time.sleep(0.5 * guest.slow)
    guest.order('x')
    off = guest.wait(r'^acpi-check: edu off: (\d+) raised, (\d+) answered, (\d+) on the line not its$', 10, since=start)
    if int(off[2]) < 100:
        raise Failure(f'the edu device was answered only {off[2]} times')
    say(f'the edu device on line 9: {off[1]} raised, {off[2]} answered, {off[3]} line interrupts that were not its')

    for run in (2, 3):
        guest.order('e')
        stopped = guest.restart(run)
        say(f'restart to run {run}, with the edu device asking throughout: run {run - 1} stopped with GPEs and fixed events '
            f'off, after {stopped[1]} PCI configuration reads and {stopped[2]} writes, all through pcid')
        say(guest.press(f'run {run}, edu asking'))
        start = guest.now()
        guest.order('x')
        off = guest.wait(r'^acpi-check: edu off: (\d+) raised, (\d+) answered, (\d+) on the line not its$', 10, since=start)
        say(f'the edu device through the restart: {off[1]} raised, {off[2]} answered in all so far')
    say(guest.press('after both restarts, idle'))
    lost = guest.lines(r'^acpid: an ACPI event found without an interrupt \((\d+) so far\)$')
    say(f'ACPI events found without an interrupt: {lost[-1] if lost else 0}')
    guest.finish()
    text = guest.text()
    bad = [line for line in text.splitlines() if FAILURES.search(line)]
    if bad:
        raise Failure(f'the log has `{bad[0]}`')
    escapes = [line for line in text.splitlines() if line.startswith('acpid:') and ('0xcf8' in line or '0xcfc' in line)]
    if escapes:
        raise Failure(f'acpid reached the configuration ports: {escapes[0]}')
    say('no line held by the kernel, nothing refused, no uACPI error or warning in the whole log')


def run_cases(directory, stamp):
    accel = os.environ.get('ACCEL', 'kvm')
    if accel == 'kvm' and not os.access('/dev/kvm', os.W_OK):
        raise SystemExit('test-qemu.py: no /dev/kvm here')
    guest = Guest(directory, accel, stamp)
    try:
        case_pc(guest, lambda line: print(f'pc: {line}', flush=True))
        print(f'pc: passed ({accel}); {guest.log.name}', flush=True)
        return []
    except Failure as failure:
        print(f'pc: FAILED ({accel}): {failure}; {guest.log.name}', flush=True)
        return ['pc']
    finally:
        guest.close()


def build():
    OUT.mkdir(parents=True, exist_ok=True)
    conf = OUT / f'{BUNDLE}.conf'
    conf.write_text(CONF)
    with open(OUT / f'{BUNDLE}.build.log', 'w') as log:
        subprocess.run(['i586/build.sh', 'bundle', BUNDLE, conf, 'pcid', 'acpid', 'acpid=acpi-check'], cwd=DROSS, check=True,
                       stdout=log, stderr=log)
    subprocess.run([sys.executable, 'i586/check-instructions.py', *(RELEASE / name for name in ['acpid', 'acpi-check', 'pcid', 'init', 'serviced'])],
                   cwd=DROSS, check=True)


def remote(host, directory):
    build()
    stamp = time.strftime('%Y%m%d-%H%M%S')
    accel = os.environ.get('ACCEL', 'kvm')
    ssh = ['ssh', '-o', 'BatchMode=yes', host]
    subprocess.run([*ssh, f'mkdir -p {shlex.quote(directory)}'], check=True)
    built = [DROSS / f'target/i586/{BUNDLE}.kernel', DROSS / f'target/i586/{BUNDLE}.bundle', Path(__file__)]
    subprocess.run(['scp', '-q', *built, f'{host}:{directory}/'], check=True)
    command = f'cd {shlex.quote(directory)} && ACCEL={shlex.quote(accel)} python3 -I {Path(__file__).name} run . {stamp}'
    result = subprocess.run([*ssh, command], stdout=subprocess.PIPE, text=True)
    print(result.stdout, end='')
    (OUT / f'{stamp}-{accel}.verdict.log').write_text(result.stdout)
    subprocess.run(['scp', '-q', f'{host}:{directory}/pc-{accel}-{stamp}.serial.log', OUT], check=False)
    print(f'logs: {OUT.relative_to(DROSS)}/*{stamp}*')
    return result.returncode


def main():
    if len(sys.argv) == 4 and sys.argv[1] == 'run':
        failed = run_cases(Path(sys.argv[2]).resolve(), sys.argv[3])
        raise SystemExit(f'failed: {" ".join(failed)}' if failed else 0)
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    raise SystemExit(remote(sys.argv[1], sys.argv[2]))


if __name__ == '__main__':
    main()
