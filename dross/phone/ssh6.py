#!/usr/bin/env python3
"""Run one command on a Dross phone over its USB network, as root, by IPv6 link-local address.

    ssh6.py [--wait SECONDS] SERIAL KEY CMD...
    ssh6.py --host SERIAL      prints ADDRESS%INTERFACE for ssh or ship.py --host

The phone is the Dross device (1209:0003) whose USB serial string is SERIAL; macOS makes an Ethernet interface for
it, and the phone answers there on its own link-local address, derived from its serial number, or on the fixed one an
older image uses (phone/usb_host.py `phone_address`, which this uses to find both). KEY is
the image's phone-client key. Host keys are not checked or saved: every image build makes a new one.

With --wait, it keeps looking for the device and retries while ssh itself fails to connect (exit 255), up to
SECONDS; the command runs at most once to completion. Exit status: the command's, 255 if ssh never connected, 2 if
the device or its interface never appeared.
"""
import argparse
import os
import subprocess
import sys
import time
from pathlib import Path

here = Path(__file__).resolve().parent
for candidate in [here, Path(os.environ.get('DROSS', '.')).resolve() / 'dross/phone']:
    if (candidate / 'usb_host.py').is_file():
        sys.path.insert(0, str(candidate))
        break
import usb_host  # noqa: E402


def interface(serial):
    """(interface, the phone's address behind it), or None."""
    devices = usb_host.listing(usb_host.ioreg)
    found = usb_host.find(devices, serial) if devices is not None else None
    name = found[1][0] if found and found[1] else None
    address = usb_host.phone_address(name, serial) if name else None
    return (name, address) if address else None


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--wait', type=float, default=0, help='seconds to keep trying for the device and a connection')
    p.add_argument('--host', action='store_true', help='print ADDRESS%%INTERFACE and exit')
    p.add_argument('serial')
    p.add_argument('key', nargs='?', type=Path)
    p.add_argument('command', nargs=argparse.REMAINDER)
    a = p.parse_args(argv)
    if not a.host and (a.key is None or not a.command):
        p.error('KEY and CMD are required')
    deadline = time.monotonic() + a.wait
    status = 2
    while True:
        found = interface(a.serial)
        if found:
            name, address = found
            if a.host:
                print(f'{address}%{name}')
                return 0
            command = usb_host.ssh_command(a.key, address, name, '-o', 'BatchMode=yes')
            status = subprocess.run([*command, ' '.join(a.command)]).returncode
            if status != 255:
                return status
        if time.monotonic() >= deadline:
            if status == 2:
                print(f'ssh6: no Dross network device with serial {a.serial}', file=sys.stderr)
            return status
        time.sleep(1)


if __name__ == '__main__':
    sys.exit(main())
