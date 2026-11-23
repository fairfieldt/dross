#!/usr/bin/env python3
"""Read the marks a pm-probe kernel left in CMOS. Run as root on SteamOS after a test
boot; --clear zeroes them before the next one. See kernel/PM.md."""
import os
import sys

RING = [0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf7, 0xe0, 0xe2, 0xe3, 0xe4, 0xeb, 0xec, 0xee, 0xdc]
LAST, COUNT = 0xfe, 0xf8
STAGES = ['WindowPause', 'TouchPause', 'GpuSuspend', 'Usb0Suspend', 'Usb1Suspend', 'PciFreeze',
          'AcpiPrepare', 'AcpiArm', 'KernelPreflight', 'KernelEnter', 'PciRestore', 'PciThaw',
          'GpuResume', 'Usb0Resume', 'Usb1Resume', 'AcpiAbort', 'AcpiWake', 'TouchResume',
          'WindowResume', 'WifiPause', 'WifiResume', 'PciCancelRestore']
KERNEL = {0x10: 'parking CPUs', 0x20: 'IOMMU stopping', 0x30: 'checkpoint', 0x40: 'final flush',
          0x41: 'SLP_EN written', 0x43: 'ready, no sleep', 0x60: 'firmware wake vector',
          0x61: 'long mode', 0x6f: 'checkpoint restored', 0x71: 'IOMMU PCI', 0x73: 'LPC and eSPI',
          0x74: 'HPET', 0x76: 'IOMMU', 0x77: 'wall clock, APs', 0x78: 'APs running',
          0x7c: 'failure logged', 0x7d: 'kernel fail-stop', 0x7e: 'coordinator message',
          0x7f: 'ready, resumed'}


def name(code):
    if code >= 0xc0 and code - 0xc0 < len(STAGES):
        return f'done {STAGES[code - 0xc0]}'
    if code >= 0x80 and code - 0x80 < len(STAGES):
        return f'begin {STAGES[code - 0x80]}'
    return KERNEL.get(code, f'{code:#x}')


def main():
    port = os.open('/dev/port', os.O_RDWR)
    def read(cell):
        os.pwrite(port, bytes([cell]), 0x72)
        return os.pread(port, 1, 0x73)[0]
    count = read(COUNT)
    cells = [RING[i % len(RING)] for i in range(max(0, count - len(RING)), count)]
    print(f'{count} marks, last {name(read(LAST))}')
    for cell in cells:
        print(f'  {name(read(cell))}')
    if sys.argv[1:] == ['--clear']:
        for cell in [*RING, LAST, COUNT]:
            os.pwrite(port, bytes([cell]), 0x72)
            os.pwrite(port, b'\0', 0x73)


main()
