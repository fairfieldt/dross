#!/usr/bin/env python3
"""Build and boot the RV32GC + Sv32 selftest kernel and bundle on qemu-system-riscv32 -M virt."""
import argparse
import os
from pathlib import Path
import selectors
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument('--cpus', type=int, default=2, help='number of RV32 harts (default: 2)')
    p.add_argument('--memory', default='256M', help='RAM size (default: 256M)')
    p.add_argument('--timeout', type=float, default=90, help='timeout in seconds (default: 90)')
    p.add_argument('--log', type=Path, default=ROOT / 'target/rv32-qemu.log')
    p.add_argument('--no-build', action='store_true')
    p.add_argument('--kernel', type=Path, default=ROOT / 'target/rv32/selftest.kernel')
    p.add_argument('--bundle', type=Path, default=ROOT / 'target/rv32/selftest.bundle')
    p.add_argument('--require', action='append', default=[], help='extra required line in log')
    a = p.parse_args()

    if not a.no_build:
        subprocess.run(['sh', str(ROOT / 'rv32/build.sh'), 'selftest'], cwd=ROOT, check=True)

    cmd = [
        'qemu-system-riscv32',
        '-machine', 'virt',
        '-cpu', 'rv32',
        '-smp', str(a.cpus),
        '-m', a.memory,
        '-kernel', str(a.kernel.resolve()),
        '-initrd', str(a.bundle.resolve()),
        '-nographic',
        '-monitor', 'none',
        '-no-reboot',
        '-nic', 'none',
    ]

    a.log.parent.mkdir(parents=True, exist_ok=True)
    required = [
        b'paging: Sv32 ready',
        b'heap: growth beyond 64 MiB and empty-segment reclaim passed',
        b'all checks passed',
    ] + [line.encode() for line in a.require]

    with subprocess.Popen(
        cmd,
        cwd=ROOT,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    ) as child, a.log.open('wb') as log:
        sel = selectors.DefaultSelector()
        sel.register(child.stdout, selectors.EVENT_READ)
        deadline = time.monotonic() + a.timeout
        output = bytearray()
        pending = bytearray()
        try:
            while True:
                if time.monotonic() >= deadline:
                    raise RuntimeError(f'QEMU timed out after {a.timeout}s; see {a.log}')
                if not sel.select(0.1):
                    if child.poll() is not None:
                        break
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
            code = child.wait(timeout=5)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            sel.close()

    missing = [s.decode() for s in required if s not in output]
    failures = [
        s.decode()
        for s in [b'panic on cpu', b'panicked at', b'FAIL ', b'checks FAILED', b'halted (failure)']
        if s in output
    ]
    if failures:
        raise RuntimeError(f'Kernel/selftest failure: {failures}; see {a.log}')
    if code != 0 or missing:
        raise RuntimeError(f'QEMU exited {code}, missing checks: {missing}; see {a.log}')
    print(f'PASS: rv32 virt ({a.cpus} harts, {a.memory}); {a.log}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
