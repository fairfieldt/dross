#!/usr/bin/env python3
"""Boots i586/build-graph.py's vaio-vm image (`cargo xtask run vaio-vm`): the VAIO PCG-C1MSX's graph in QEMU's pc
machine, shaped like the VAIO as far as QEMU goes. The BIOS starts GRUB from the IDE disk (i586/disk.py), as the
machine's would from its own; GRUB sets a VBE mode on the card and loads the kernel and the bundle.

  i586/run-vm.py IMAGE --log LOG [--hold] [--keep-disk] [--vnc ADDRESS:DISPLAY] [--qmp SOCKET] [--ssh PORT]

  pentium, 112 MB    what the TM5800 offers and what ours shows (vaio/HARDWARE.md): no SSE, no CMOV
  PIIX IDE           disk.img as the primary master: GRUB and the boot partition, the data volume as partition 2;
                     boot.img, where the image has one, as the primary slave: the boot slots' FAT volume, as the
                     VAIO's D:\\dross\\boot.img, for boot-image (writes to it are dropped at the end)
  ATI RV100          QEMU's nearest to the Mobility Radeon M6: GRUB's 800x600 (its VBE BIOS has no 1280x600), then
                     radeond's 1280x600, the panel's
  PS/2               the pc machine's own keyboard and mouse, where the VAIO's keyboard and stick are
  two OHCI           at 00:0f.0 and 00:14.0, where the VAIO's ALi M5237s are, a USB keyboard on one, a mouse on the other
  RTL8139            at 00:0b.0 with no network behind it, as the VAIO's is without its port replicator
  usb-net            with --ssh: a CDC-ECM adapter on the first OHCI's port 2, as the VAIO's network is a USB adapter,
                     on QEMU's user network with the guest's port 22 at the host's 127.0.0.1:PORT

KVM on an x86_64 Linux host (voyage); never TCG on a Mac. ACCEL=tcg on such a host checks that nothing runs an
instruction a Pentium lacks. The kernel's log (COM1) goes to LOG. --hold is a session (tools/vm_session.py): QEMU runs
until it exits, at the session's end (-no-reboot). Without it the run ends once LOG has --until and every --require,
or fails after --timeout seconds. The disk is a copy of the image's disk.img, so each run starts from the same disk;
--keep-disk boots the image's own."""
import argparse
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

MEMORY_MIB = 112
# Where the VAIO's functions are (vaio/HARDWARE.md's table).
OHCI = ['0x0f', '0x14']
RTL8139 = '0x0b'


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


def command(disk, log, monitor, accel, cpu, memory, vnc, slots=None, ssh=None):
    network = ['-device', 'usb-net,bus=ohci0.0,port=2,netdev=usbnet', '-netdev',
               f'user,id=usbnet,hostfwd=tcp:127.0.0.1:{ssh}-:22'] if ssh else []
    return ['qemu-system-i386', '-machine', f'pc,accel={accel}', '-cpu', cpu, '-m', str(memory),
            '-drive', f'file={disk},if=ide,index=0,media=disk,format=raw',
            *(['-drive', f'file={slots},if=ide,index=1,media=disk,format=raw,snapshot=on'] if slots else []),
            '-vga', 'none', '-device', 'ati-vga,model=rv100',
            *[word for n, addr in enumerate(OHCI) for word in ('-device', f'pci-ohci,id=ohci{n},addr={addr}')],
            '-device', 'usb-kbd,bus=ohci0.0,port=1', '-device', 'usb-mouse,bus=ohci1.0', *network,
            '-nic', 'none', '-device', f'rtl8139,addr={RTL8139}',
            '-audio', 'none', '-serial', f'file:{log}', '-monitor', 'none', '-qmp', f'unix:{monitor},server=on,wait=off',
            '-no-reboot', *(['-vnc', f'{vnc},password=on'] if vnc else ['-display', 'none'])]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('image', type=Path, help='i586/build-graph.py --platform vaio-vm --out directory')
    parser.add_argument('--log', type=Path, required=True)
    parser.add_argument('--hold', action='store_true', help='a session: run until QEMU exits')
    parser.add_argument('--keep-disk', action='store_true', help="boot the image's own disk.img, not a copy")
    parser.add_argument('--vnc', metavar='ADDRESS:DISPLAY', help="the screen over VNC there, with the password QMP's "
                        'set_password gives')
    parser.add_argument('--qmp', type=Path, metavar='SOCKET', help="QEMU's QMP here (default a private one)")
    parser.add_argument('--ssh', type=int, metavar='PORT', help="a USB network adapter, the guest's SSH at the host's "
                        '127.0.0.1:PORT')
    parser.add_argument('--until', default='launcher: lists ', help='without --hold: end once LOG has this')
    parser.add_argument('--require', action='append', default=[], help='without --hold: a line LOG must also have')
    parser.add_argument('--timeout', type=int, default=300)
    parser.add_argument('--screenshot', type=Path, help='a PPM of the screen at the end (without --hold)')
    a = parser.parse_args()
    accel, cpu = os.environ.get('ACCEL', 'kvm'), os.environ.get('CPU', 'pentium')
    if sys.platform == 'darwin':
        raise SystemExit('run-vm.py: not on a Mac (no KVM, and no TCG here); run it on an x86_64 Linux machine')
    if accel == 'kvm' and not os.access('/dev/kvm', os.W_OK):
        raise SystemExit('run-vm.py: no /dev/kvm here; run it on an x86_64 Linux machine with KVM')
    image = a.image.resolve()
    if not (image / 'disk.img').is_file():
        raise SystemExit(f'run-vm.py: {image} has no disk.img (i586/build-graph.py --platform vaio-vm)')
    log = a.log.resolve()
    log.parent.mkdir(parents=True, exist_ok=True)
    # Beside the log, not in /tmp: the disk's copy is hundreds of MB, and a shared host's /tmp may be memory.
    scratch = Path(tempfile.mkdtemp(prefix='vaio-vm-', dir=log.parent))
    try:
        disk = image / 'disk.img'
        if not a.keep_disk:
            copy = scratch / 'disk.img'
            subprocess.run(['cp', '--reflink=auto', disk, copy], check=True)
            disk = copy
        monitor = a.qmp.resolve() if a.qmp else scratch / 'qmp.sock'
        log.write_bytes(b'')
        slots = image / 'boot.img'
        cmd = command(disk, log, monitor, accel, cpu, MEMORY_MIB, a.vnc, slots if slots.is_file() else None, a.ssh)
        print(' '.join(str(word) for word in cmd), flush=True)
        child = subprocess.Popen([str(word) for word in cmd], stdin=subprocess.DEVNULL)
        if a.hold:
            sys.exit(child.wait())
        deadline = time.monotonic() + a.timeout
        wanted = [a.until, *a.require]
        while child.poll() is None and time.monotonic() < deadline:
            text = log.read_text(errors='replace')
            if all(line in text for line in wanted):
                # A moment for what follows to reach the log.
                time.sleep(5)
                break
            time.sleep(1)
        if child.poll() is None:
            if a.screenshot:
                qmp(monitor, 'screendump', filename=str(a.screenshot.resolve()))
            qmp(monitor, 'quit')
            child.wait(30)
        text = log.read_text(errors='replace')
        missing = [line for line in wanted if line not in text]
        for line in missing:
            print(f'run-vm.py: missing: {line}', file=sys.stderr)
        sys.exit(1 if missing else 0)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


if __name__ == '__main__':
    main()
