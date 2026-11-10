#!/usr/bin/env python3
"""Run native RV64 acceptance checks with an older RV64GC CPU model."""
import argparse
import os
from pathlib import Path
import selectors
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from fdt_entropy import with_seed
p = argparse.ArgumentParser()
p.add_argument('--program', choices=['rv-smoke', 'rv-desktop'], default='rv-smoke')
p.add_argument('--machine', choices=['virt', 'sifive_u'], default='sifive_u')
p.add_argument('--cpus', type=int, choices=range(1, 65), default=4, metavar='1-64',
               help='application harts, up to the kernel\'s 64 (at most 4 on sifive_u)')
p.add_argument('--timeout', type=float, default=45)
p.add_argument('--log', type=Path, default=ROOT / 'target/rv64-qemu.log')
p.add_argument('--no-build', action='store_true')
p.add_argument('--initrd', type=Path, help='module bundle, for rv-desktop with Mesa')
p.add_argument('--memory', default='256M')
p.add_argument('--require', action='append', default=[], help='another line the log must contain')
p.add_argument('--dtb', type=Path, help='private firmware fixture for native boot regression')
p.add_argument('--overflow-test', nargs='?', const='fresh', choices=['fresh', 'boot', 'far', 'irq'],
               help='overflow a kernel stack, which must be reported: a fresh one (default), the boot CPU\'s own, '
                    'by a jump past the guard page, or by an interrupt after that jump')
a = p.parse_args()
if a.machine == 'sifive_u' and a.cpus > 4:
    p.error('sifive_u has 4 application harts')
if not a.no_build:
    subprocess.run([str(ROOT / 'rv64/build.sh'), a.program], cwd=ROOT, check=True)
cmd = ['qemu-system-riscv64', '-machine', a.machine, '-cpu', 'sifive-u54',
       '-smp', str(a.cpus + (a.machine == 'sifive_u')), '-m', a.memory,
       '-kernel', str(ROOT / ('target/dross-rv64-rv-desktop.Image' if a.program == 'rv-desktop' else 'target/dross-rv64.Image')),
       '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
if a.initrd is not None:
    cmd += ['-initrd', str(a.initrd.resolve())]
a.log.parent.mkdir(parents=True, exist_ok=True)
seeded = None
if a.dtb is not None:
    cmd += ['-dtb', str(a.dtb.resolve())]
elif a.machine == 'sifive_u':
    # QEMU gives sifive_u no rng-seed, and the kernel starts no program without entropy: add this run's own.
    seeded = a.log.with_suffix('.dtb')
    dump = [f'{a.machine},dumpdtb={seeded}' if arg == a.machine else arg for arg in cmd[:cmd.index('-kernel')]]
    subprocess.run(dump, check=True, capture_output=True)
    seeded.write_bytes(with_seed(seeded.read_bytes(), os.urandom(32)))
    cmd += ['-dtb', str(seeded)]
if a.overflow_test:
    cmd += ['-append', f'dross.overflow-test={a.overflow_test}']
required = [b'growth beyond 64 MiB and empty-segment reclaim passed',
            b'page-table allocation rollback and retry passed',
            b'all 4 partial ELF preparation failures reclaim account and retry',
            b'all 4 partial thread failures reclaim account and scheduler count', b'FP, FCSR and untrusted TP preservation passed', b'native process and bootstrap passed', b'timer deadlines and event queue passed',
            b'threads and cross-core wakeups passed', b'same-CPU wake and kill latency passed', b'process IPC, handle transfer and account reclamation passed',
            b'user fault containment and reclamation passed', b'wired IRQ authority, ACK and UART RX passed',
            b'PLIC bind/close churn on a live interrupt passed', b'rv-smoke: PASS']
if a.program == 'rv-smoke':
    required.append(b'rv-smoke: native RANDOM boundary and oversized output passed')
if a.program == 'rv-desktop':
    required = [b'rv-desktop: shared-window snapshots and framebuffer presentation PASS',
                b'rv-desktop: native terminal first frame acknowledged PASS',
                b'rv-desktop: compositor, terminal and surface reclamation PASS']
required.append(b'physical DMA pin, rollback and quiescent reclamation passed')
required += [line.encode() for line in a.require]
if a.overflow_test:
    required = [b'audit: overflowing ', b'panic on cpu 0', b'kernel stack overflow: sepc']
with subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                      stderr=subprocess.STDOUT) as child, a.log.open('wb') as log:
    sel = selectors.DefaultSelector()
    sel.register(child.stdout, selectors.EVENT_READ)
    deadline = time.monotonic() + a.timeout
    output = bytearray()
    pending = bytearray()
    sent = 0
    halted = False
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
                if b'rv64: shutdown unavailable; halted (success)' in line or (
                        a.overflow_test and b'rv64: shutdown unavailable; halted (failure)' in line):
                    halted = True
                    child.terminate()
                if sent < 2 and (b'UART RX ready' in line or b'UART RX received' in line):
                    child.stdin.write(b'Z')
                    child.stdin.flush()
                    sent += 1
        code = child.wait(timeout=2)
        missing = [s.decode() for s in required if s not in output]
        failures = [s.decode() for s in [b'panic on cpu', b'panicked at', b'halted (failure)'] if s in output]
        if failures and not a.overflow_test:
            raise RuntimeError(f'Kernel/program failure: {failures}; see {a.log}')
        if (code != 0 and not (halted and code == -15) and not a.overflow_test) or missing:
            raise RuntimeError(f'QEMU status {code}, missing checks: {missing}; see {a.log}')
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        sel.close()
        if seeded is not None:
            seeded.unlink(missing_ok=True)
print(f'PASS: {a.machine}, {a.cpus} application harts; {a.log}')
