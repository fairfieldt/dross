#!/usr/bin/env python3
"""Fresh memory reaches a process zeroed (AArch64 QEMU under HVF): one zero-check run fills large plain and contiguous
allocations with a pattern and exits; a second allocates the same and must read only zeros. Build first, from dross/:
  sh aarch64/build.sh virtio
  cargo build --release --target aarch64-unknown-none -p service-check --bin zero-check
"""
import argparse
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

CONF = '''native-check zero-check 0 %mode=fill %mib=256 %rounds=4
native-check zero-check 0 %mode=check %mib=256 %rounds=4
native-check zero-check 0 %mode=fill %mib=64 %rounds=16
native-check zero-check 0 %mode=check %mib=64 %rounds=16
reboot
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle and the guest log')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    machine = guest.Guest(work, CONF, modules=[('zero-check', guest.NATIVE / 'zero-check')], rootfs=False)
    try:
        machine.finish(240)
    finally:
        machine.close()
    log = machine.output.decode(errors='replace')
    checks = [line for line in log.splitlines() if 'zero-check:' in line and 'checked' in line]
    if len(checks) != 2 or any(' 0 bytes not zero' not in line for line in checks):
        raise SystemExit(f'fresh memory not zero, or a check missing: {checks} (see {machine.log})')
    print('fresh memory zeroed across processes: pass')


if __name__ == '__main__':
    main()
