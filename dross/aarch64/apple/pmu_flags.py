#!/usr/bin/env python3
"""Read hallow's PMU boot stage and shutdown flag through the installed m1n1 proxy, and optionally clear the flag.

Run with the host tools' venv Python inside a hallow lease, e.g.
  gpuq --on hallow run ID -- target/apple-m2/venv/bin/python aarch64/apple/pmu_flags.py [--clear-shutdown-flag]
with M1N1DEVICE set to the primary m1n1 port. dross's power-off sets the flag (as Linux's macsmc-reboot does);
iBoot normally clears it on the next start, and a stale set flag would turn a later reset into a power-off.
Cells: t8112.dtsi pmic@e boot-stage 0xf701, shutdown-flag 0xf70f bit 3.
"""
import argparse
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
BOOT_STAGE, SHUTDOWN_FLAG, BIT = 0xf701, 0xf70f, 1 << 3


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--clear-shutdown-flag', action='store_true')
    args = parser.parse_args()
    sys.path.insert(0, str(args.tools / 'vendor/m1n1/proxyclient'))
    from m1n1.setup import u  # stock setup also clears the PMU panic counter
    from m1n1.hw.pmu import PMU
    pmu = PMU(u)
    assert pmu.bus_type == 'spmi' and pmu.primary and pmu.reg == 0xe, (pmu.bus_type, pmu.reg)
    record = {'boot_stage': pmu.spmi.read8(pmu.reg, BOOT_STAGE), 'shutdown_flag_byte': pmu.spmi.read8(pmu.reg, SHUTDOWN_FLAG)}
    if args.clear_shutdown_flag and record['shutdown_flag_byte'] & BIT:
        pmu.spmi.write8(pmu.reg, SHUTDOWN_FLAG, record['shutdown_flag_byte'] & ~BIT)
        record['cleared_to'] = pmu.spmi.read8(pmu.reg, SHUTDOWN_FLAG)
    print(json.dumps(record))


if __name__ == '__main__':
    main()
