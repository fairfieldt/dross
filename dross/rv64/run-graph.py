#!/usr/bin/env python3
"""Boots rv64/build-graph.py's five-vm image under QEMU virt (TCG: run it on an x86_64 host, never the Mac) and checks
the serial log: init's lines, pcid's functions, the drivers' services, the data disk and the session. Each --step
ACTION:NAME then runs once the session is up, typed into the terminal the launcher opened (QEMU's USB keyboard,
through usbd and the window server): `restart:NAME` (initctl restart: a stop request, then a new run), `kill:NAME`
(initctl kill: ended as a crash would), `files:NAME` (a file written to the data disk and read back) and
`read:NAME=TEXT` (a file an earlier boot of the same disk, --keep-disk, wrote) and `end:NAME` (`reboot`: the session
ends, and init must stop the %end-stop service NAME cleanly before the reset; give it last). A restart or
kill passes when init logs the service's next start and the step's own check line reaches the console.
--screenshot FILE keeps a PPM of the display at the end (QEMU's screendump over QMP).

The data disk is a copy of the image's data.img, so a run starts from the same disk; --keep-disk uses the image's own."""
import argparse
import json
import os
import re
from pathlib import Path
import selectors
import shutil
import socket
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
# What every five-vm boot must print: pcid on the ECAM, the display and disk drivers as services, the disk mounted, the
# session on the scanout.
REQUIRED = ['functions on pci-ecam', 'vm-display: ', 'windowd: display ', 'scanout', 'xhci ']


# QEMU key names for what the steps type.
KEYS = {' ': ['spc'], '-': ['minus'], '/': ['slash'], '.': ['dot'], '>': ['shift', 'dot'], '&': ['shift', '7'],
        '=': ['equal'], '$': ['shift', '4'], '\n': ['ret'], '_': ['shift', 'minus'], ';': ['semicolon'], '|': ['shift', 'backslash'], '?': ['shift', 'slash']}


def keys(text):
    for c in text:
        if c.isalpha() and c.islower() or c.isdigit():
            yield [c]
        elif c.isalpha():
            yield ['shift', c.lower()]
        else:
            yield KEYS[c]


def qmp_type(path, text):
    """Types `text` on QEMU's USB keyboard, a key at a time."""
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(30)
        s.connect(str(path))
        reader = s.makefile('rb')
        reader.readline()
        def call(message):
            s.sendall(json.dumps(message).encode() + b'\n')
            while True:
                reply = json.loads(reader.readline())
                if 'return' in reply or 'error' in reply:
                    return reply
        call({'execute': 'qmp_capabilities'})
        for names in keys(text):
            call({'execute': 'send-key', 'arguments': {'keys': [{'type': 'qcode', 'data': n} for n in names], 'hold-time': 80}})
            # usbd polls QEMU's controller (no MSI on the ECAM): a slower hand keeps every key.
            time.sleep(0.35)


def command(step, number):
    """What a step types, and the console line that says it ran."""
    action, name = step.split(':', 1)
    mark = f'five-vm-step-{number}'
    if action in ('restart', 'kill'):
        return f'initctl {action} {name}; echo {mark} $? > /dev/console\n', f'{mark} 0'
    if action == 'read':
        # `read:NAME=TEXT`: a file an earlier boot wrote (--keep-disk), read from the disk.
        name, _, text = name.partition('=')
        return f'cat /disk/home/{name} > /dev/console\n', text
    if action == 'end':
        return 'reboot\n', f"power: {name} stopped for the session's end ("
    if action == 'files':
        path = f'/disk/home/{name}'
        return (f'echo {mark} > {path}; sync; cat {path} > /dev/console\n', mark)
    raise SystemExit(f'unknown step {step}')


def qmp(path, command, **arguments):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(30)
        s.connect(str(path))
        reader = s.makefile('rb')
        reader.readline()
        for message in [{'execute': 'qmp_capabilities'}, {'execute': command, 'arguments': arguments}]:
            s.sendall(json.dumps(message).encode() + b'\n')
            while True:
                reply = json.loads(reader.readline())
                if 'return' in reply or 'error' in reply:
                    break
        return reply


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path, help='rv64/build-graph.py --out directory')
    parser.add_argument('--log', type=Path, required=True)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--cpus', type=int, default=4)
    parser.add_argument('--memory', default='4G')
    parser.add_argument('--require', action='append', default=[], help='another line the log must contain')
    parser.add_argument('--until', default='DROSS_SOURCE_SHA=', help='stop once the log has this, and everything required')
    parser.add_argument('--settle', type=int, default=20, help='seconds to keep running after --until')
    parser.add_argument('--step', action='append', default=[], help='restart:NAME, kill:NAME or files:NAME, in order')
    parser.add_argument('--screenshot', type=Path)
    parser.add_argument('--keep-disk', action='store_true')
    parser.add_argument('--fsck', action='store_true', help='e2fsck -fn the data disk after the run: it must be clean')
    parser.add_argument('--hold', action='store_true', help='a session (tools/vm_session.py): run until QEMU ends, '
                        'with no --timeout, --until or --step')
    parser.add_argument('--vnc', metavar='ADDRESS:DISPLAY', help="also show the screen over VNC there, with a password "
                        "QMP's set_password gives")
    parser.add_argument('--qmp', type=Path, metavar='SOCKET', help="QEMU's QMP on this Unix socket (default a private one)")
    a = parser.parse_args()
    image = a.image.resolve()
    a.log.parent.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix='five-vm-'))
    disk = image / 'data.img'
    if not a.keep_disk:
        shutil.copyfile(disk, scratch / 'data.img')
        disk = scratch / 'data.img'
    if a.hold and a.step:
        parser.error('--hold runs a session: no --step')
    monitor = a.qmp.resolve() if a.qmp else scratch / 'qmp.sock'
    cmd = ['qemu-system-riscv64', '-machine', 'virt', '-cpu', 'rv64', '-smp', str(a.cpus), '-m', a.memory,
           '-kernel', str(image / 'kernel.Image'), '-initrd', str(image / 'desktop.bundle'),
           '-device', 'bochs-display', '-display', 'none', '-serial', 'stdio', '-monitor', 'none',
           '-qmp', f'unix:{monitor},server=on,wait=off', '-no-reboot', '-nic', 'none',
           '-drive', f'file={disk},if=none,format=raw,id=data', '-device', 'nvme,serial=five-vm,drive=data',
           '-device', 'qemu-xhci', '-device', 'usb-kbd', '-device', 'usb-mouse',
           *(['-vnc', f'{a.vnc},password=on'] if a.vnc else [])]
    required = REQUIRED + a.require
    steps = list(enumerate(a.step))
    passed, waiting = [], None
    print(' '.join(cmd), flush=True)
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, \
            a.log.open('wb') as log:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        deadline, settled = time.monotonic() + (float('inf') if a.hold else a.timeout), None
        output, pending = bytearray(), bytearray()
        try:
            while True:
                now = time.monotonic()
                if now >= deadline:
                    raise SystemExit(f'FAIL: timed out after {a.timeout} s; see {a.log}')
                if waiting and waiting[1].encode() in output[waiting[2]:]:
                    passed.append(waiting[0])
                    print(f'STEP PASS: {waiting[0]}', flush=True)
                    waiting, settled = None, now + a.settle
                if waiting and now >= waiting[3]:
                    if a.screenshot:
                        qmp(monitor, 'screendump', filename=str(a.screenshot.resolve()))
                    raise SystemExit(f'FAIL: step {waiting[0]} gave no {waiting[1]!r}; see {a.log}')
                if settled and now >= settled and not waiting:
                    if steps:
                        number, step = steps.pop(0)
                        text, mark = command(step, number)
                        waiting = (step, mark, len(output), now + 120)
                        qmp_type(monitor, text)
                        continue
                    break
                if not selector.select(.2):
                    continue
                chunk = os.read(child.stdout.fileno(), 65536)
                if not chunk:
                    break
                log.write(chunk)
                log.flush()
                output += chunk
                pending += chunk
                while b'\n' in pending:
                    line, _, pending = pending.partition(b'\n')
                    print(line.decode(errors='replace').rstrip('\r'), flush=True)
                if not a.hold and settled is None and a.until.encode() in output and all(r.encode() in output for r in required):
                    settled = time.monotonic() + a.settle
            if a.screenshot and child.poll() is None:
                a.screenshot.parent.mkdir(parents=True, exist_ok=True)
                print(qmp(monitor, 'screendump', filename=str(a.screenshot.resolve())), flush=True)
            if waiting:
                raise SystemExit(f'FAIL: step {waiting[0]} gave no {waiting[1]!r} before QEMU ended; see {a.log}')
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            shutil.rmtree(scratch, ignore_errors=True)
    if a.fsck and not a.keep_disk:
        raise SystemExit('--fsck checks the image\'s own disk: give --keep-disk')
    text = output.decode(errors='replace')
    if a.fsck:
        sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
        # The run ended with QEMU stopped, not an unmount: replay the journal on a copy, as a mount would, then the
        # read-only check must find nothing.
        copy = image / 'data-fsck.img'
        shutil.copyfile(image / 'data.img', copy)
        subprocess.run([sbin / 'e2fsck', '-E', 'journal_only', '-y', str(copy)], capture_output=True)
        checked = subprocess.run([sbin / 'e2fsck', '-fn', str(copy)], capture_output=True, text=True)
        copy.unlink()
        print(checked.stdout + checked.stderr, flush=True)
        if checked.returncode != 0:
            raise SystemExit(f'FAIL: e2fsck found the data disk damaged; see {a.log}')
        print('e2fsck: the data disk is clean', flush=True)
    missing = [r for r in required if r not in text]
    failures = [f for f in ['panic on cpu', 'panicked at', 'halted (failure)', 'boot failure',
                            "power: a disk's controller did not stop cleanly"] if f in text]
    for step in a.step:
        action, name = step.split(':', 1)
        if action in ('restart', 'kill') and len(re.findall(rf'service {re.escape(name)}: start \d+'.encode(), output)) < 2:
            failures.append(f'{step}: no second start')
    if missing or failures:
        raise SystemExit(f'FAIL: missing {missing}, failures {failures}; see {a.log}')
    print(f'PASS: five-vm; {a.log}')


if __name__ == '__main__':
    main()
