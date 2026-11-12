#!/usr/bin/env python3
"""Read the previous dross boot's kernel log out of hallow's RAM through the installed m1n1 proxy.

After an SMC restart (or a watchdog reset), RAM may still hold the kernel's 1 MiB log ring (kernel/src/log_ring.rs,
records in /dev/kmsg form "6,SEQ,USEC,-;TEXT\\n"). This scans upward from the address the run's console log says the
kernel was loaded at, finds the first record and prints the records. Run with the host tools' venv Python inside a
hallow lease, with M1N1DEVICE set:
  gpuq --on hallow run ID -- target/apple-m2/venv/bin/python aarch64/apple/postmortem_log.py RUN_DIR/hardware/native.log
Nothing found means the RAM was cleared or overwritten, not that the boot logged nothing.
"""
import argparse
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
SPAN = 48 << 20
CHUNK = 1 << 20
RING = 1 << 20


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('console', type=Path, help="the run's hardware/native.log")
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--out', type=Path, help='write the recovered records here')
    args = parser.parse_args()
    loaded = re.findall(r'Loading \d+ bytes to (0x[0-9a-f]+)', args.console.read_text(errors='replace'))
    if not loaded:
        parser.error('no kernel load address in the console log')
    base = int(loaded[0], 16)
    sys.path.insert(0, str(args.tools / 'vendor/m1n1/proxyclient'))
    from m1n1.setup import iface  # stock setup also clears the PMU panic counter
    start = None
    for offset in range(0, SPAN, CHUNK):
        data = iface.readmem(base + offset, CHUNK)
        match = re.search(rb'6,0,\d+,-;', data)
        if match:
            start = base + offset + match.start()
            break
    if start is None:
        print(f'no log ring within {SPAN >> 20} MiB above {base:#x}')
        return 1
    data = iface.readmem(start, RING)
    text = data.split(b'\0', 1)[0].decode(errors='replace')
    records = [line for line in text.split('\n') if re.match(r'6,\d+,\d+,-;', line)]
    print(f'log ring at {start:#x}: {len(records)} records', file=sys.stderr)
    output = '\n'.join(records) + '\n'
    if args.out:
        args.out.write_text(output)
    else:
        sys.stdout.write(output)
    return 0


if __name__ == '__main__':
    sys.exit(main())
