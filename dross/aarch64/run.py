#!/usr/bin/env python3
"""Run the native AArch64 acceptance suite on QEMU virt, under HVF on a Mac and KVM on an arm64 Linux host."""
import argparse
import os
from pathlib import Path
import platform
import selectors
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
p = argparse.ArgumentParser()
p.add_argument('--cpus', type=int, default=4)
p.add_argument('--timeout', type=float, default=45)
p.add_argument('--log', type=Path, default=ROOT / 'target/aarch64-qemu.log')
p.add_argument('--no-build', action='store_true')
p.add_argument('--image', type=Path, help='Use an existing kernel Image with --no-build.')
p.add_argument('--accel', default='hvf' if platform.system() == 'Darwin' else 'kvm')
# cortex-a72 under TCG has no PAN and needs the data cache cleaned for instruction fetch, unlike an M3 under HVF.
p.add_argument('--cpu', help='CPU model; by default the host, or max under TCG')
p.add_argument('--gic-version', type=int, choices=[2, 3], default=3, help='GIC version for QEMU virt (2 or 3)')
p.add_argument('--overflow-test', nargs='?', const='fresh', choices=['fresh', 'boot', 'far', 'irq'],
               help='overflow a kernel stack, which must be reported: a fresh one (default), the boot CPU\'s own, '
                    'by a jump past the guard page, or by an interrupt after that jump')
a = p.parse_args()
if a.image and not a.no_build:
    p.error('--image requires --no-build')
if not a.no_build:
    subprocess.run([str(ROOT / 'aarch64/build.sh'), 'rv-smoke'], cwd=ROOT, check=True)
cmd = ['qemu-system-aarch64', '-machine', f'virt,gic-version={a.gic_version}', '-accel', a.accel,
       '-cpu', a.cpu or ('max' if a.accel == 'tcg' else 'host'),
       '-smp', str(a.cpus), '-m', '512M',
       '-kernel', str(a.image.resolve() if a.image else ROOT / 'target/dross-aarch64.Image'),
       '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
if a.overflow_test:
    cmd += ['-append', f'dross.overflow-test={a.overflow_test}']
a.log.parent.mkdir(parents=True, exist_ok=True)
required = [b'growth beyond 64 MiB and empty-segment reclaim passed',
            b'page-table allocation rollback and retry passed',
            b'all 4 partial ELF preparation failures reclaim account and retry',
            b'all 4 partial thread failures reclaim account and scheduler count',
            b'physical DMA pin, rollback and quiescent reclamation passed',
            b'native RANDOM boundary and oversized output passed',
            b'FP, FCSR and untrusted TP preservation passed', b'native process and bootstrap passed',
            b'timer deadlines and event queue passed', b'threads and cross-core wakeups passed', b'same-CPU wake and kill latency passed',
            b'process IPC, handle transfer and account reclamation passed',
            b'user fault containment and reclamation passed', b'wired IRQ authority, ACK and UART RX passed',
            b'rv-smoke: PASS', b'aarch64: shutdown (success)']
if a.overflow_test:
    required = [b'audit: overflowing ', b'panic on cpu 0', b'kernel stack overflow: pc', b'aarch64: shutdown (failure)']
with subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                      stderr=subprocess.STDOUT) as child, a.log.open('wb') as log:
    sel = selectors.DefaultSelector()
    sel.register(child.stdout, selectors.EVENT_READ)
    deadline = time.monotonic() + a.timeout
    output = bytearray()
    pending = bytearray()
    sent = 0
    try:
        while True:
            if time.monotonic() >= deadline:
                raise RuntimeError(f'QEMU timed out after {a.timeout}s; see {a.log}')
            if not sel.select(.1):
                continue
            chunk = os.read(child.stdout.fileno(), 65536)
            if not chunk:
                break
            log.write(chunk)
            log.flush()
            output.extend(chunk)
            pending.extend(chunk)
            while b'\n' in pending:
                line, _, pending = pending.partition(b'\n')
                print(line.decode(errors='replace').rstrip('\r'), flush=True)
                if sent < 2 and (b'UART RX ready' in line or b'UART RX received' in line):
                    child.stdin.write(b'Z')
                    child.stdin.flush()
                    sent += 1
        code = child.wait(timeout=2)
        missing = [s.decode() for s in required if s not in output]
        failures = [s.decode() for s in [b'panic on cpu', b'panicked at', b'aarch64: shutdown (failure)'] if s in output]
        if failures and not a.overflow_test:
            raise RuntimeError(f'Kernel/program failure: {failures}; see {a.log}')
        if code != 0 or missing:
            raise RuntimeError(f'QEMU status {code}, missing checks: {missing}; see {a.log}')
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        sel.close()
print(f'PASS: {a.accel}, {a.cpus} CPUs; {a.log}')
