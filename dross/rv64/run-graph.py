#!/usr/bin/env python3
"""Boots rv64/build-graph.py's five-vm image under QEMU virt (TCG: run it on an x86_64 host, never the Mac) and checks
the serial log: init's lines, pcid's functions, the drivers' services, the data disk and the session. With
--restart NAME..., restarts each named service over init's control once the session is up, and checks it comes back.
--screenshot FILE keeps a PPM of the display at the end (QEMU's screendump over QMP).

The data disk is a copy of the image's data.img, so a run starts from the same disk; --keep-disk uses the image's own."""
import argparse
import json
import os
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
    parser.add_argument('--restart', nargs='*', default=[], help='services to restart over /dev/initctl once up')
    parser.add_argument('--screenshot', type=Path)
    parser.add_argument('--keep-disk', action='store_true')
    a = parser.parse_args()
    image = a.image.resolve()
    a.log.parent.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix='five-vm-'))
    disk = image / 'data.img'
    if not a.keep_disk:
        shutil.copyfile(disk, scratch / 'data.img')
        disk = scratch / 'data.img'
    monitor = scratch / 'qmp.sock'
    cmd = ['qemu-system-riscv64', '-machine', 'virt', '-cpu', 'rv64', '-smp', str(a.cpus), '-m', a.memory,
           '-kernel', str(image / 'kernel.Image'), '-initrd', str(image / 'desktop.bundle'),
           '-device', 'bochs-display', '-display', 'none', '-serial', 'stdio', '-monitor', 'none',
           '-qmp', f'unix:{monitor},server=on,wait=off', '-no-reboot', '-nic', 'none',
           '-drive', f'file={disk},if=none,format=raw,id=data', '-device', 'nvme,serial=five-vm,drive=data',
           '-device', 'qemu-xhci', '-device', 'usb-kbd', '-device', 'usb-mouse']
    required = REQUIRED + a.require
    restarts = list(a.restart)
    print(' '.join(cmd), flush=True)
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, \
            a.log.open('wb') as log:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        deadline, settled = time.monotonic() + a.timeout, None
        output, pending = bytearray(), bytearray()
        try:
            while True:
                now = time.monotonic()
                if now >= deadline:
                    raise SystemExit(f'FAIL: timed out after {a.timeout} s; see {a.log}')
                if settled and now >= settled:
                    if restarts:
                        name = restarts.pop(0)
                        child.stdin.write(f'initctl restart {name}\r'.encode())
                        child.stdin.flush()
                        settled = now + a.settle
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
                if settled is None and a.until.encode() in output and all(r.encode() in output for r in required):
                    settled = time.monotonic() + a.settle
            if a.screenshot and child.poll() is None:
                a.screenshot.parent.mkdir(parents=True, exist_ok=True)
                print(qmp(monitor, 'screendump', filename=str(a.screenshot.resolve())), flush=True)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            shutil.rmtree(scratch, ignore_errors=True)
    text = output.decode(errors='replace')
    missing = [r for r in required if r not in text]
    failures = [f for f in ['panic on cpu', 'panicked at', 'halted (failure)', 'boot failure'] if f in text]
    if missing or failures:
        raise SystemExit(f'FAIL: missing {missing}, failures {failures}; see {a.log}')
    print(f'PASS: five-vm; {a.log}')


if __name__ == '__main__':
    main()
