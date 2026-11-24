#!/usr/bin/env python3
"""Read the phone's USB console on the Mac: wait for a Dross device with the console (1209:0002 alone, 1209:0003 with
the network), open its serial port with DTR set, and save everything it sends until the device leaves the bus, which
is how every image ends, or --read runs out (900 s, past the 10 min session cap).

Run it before the boot, from anywhere; it needs no administrator rights and changes no settings:

    python3 dross/phone/usb_console.py --out results/oneplus-6/port-20261111/usb/console-N.log

It writes the text to --out, a record (device properties, times, byte count, why it stopped) to
--out with .json added, and prints the text as it arrives. Only the Dross device's properties are
recorded. Exit status: 0 if any text arrived, 1 if the port opened but sent nothing, 2 if the
device never appeared, 3 if no usable serial port opened. When booting a RAM image, start the reader in fastboot
before sending the image. The bootloader disconnects; --wait covers enumeration and the later publication of the
callout device. Use --serial and --rejoin 0 for evidence from exactly one startup.

When the device leaves and comes back within --rejoin seconds (dwc3d restarted on the running phone: a stop, a crash
or a shipped build), the port is opened again and the text goes on in the same file. A restarted dwc3d goes on from
where its previous run's console had reached after a stop, and from the oldest kernel log record after a crash. Each
return is in the record as a rejoin; --rejoin 0 ends at the first departure.

A phone in normal use has no end of its own. To restart it from the Mac:

    python3 dross/phone/usb_console.py --restart

This writes the console's restart request (`dross: restart`) to the port and waits for the device to leave the bus.
The phone shuts down and starts the OS installed on it. Exit status: 0 once the device has left, 2
if there was no device, 3 if it had no port, 4 if it was still there 30 s after the request.

To restart it into its fastboot screen instead, ready for `fastboot boot` or `fastboot flash`, with no buttons:

    python3 dross/phone/usb_console.py --fastboot

This sends `dross: restart bootloader` and waits the same way; `fastboot -s SERIAL devices` lists the phone a few
seconds later. With two phones on the
Mac, --serial names one by its serial number (the one adb and fastboot show): without it the first found is used, and
the other still being there reads as this one not having left. Holding power for about
12 s remains the way out when the phone does not answer.
"""
import argparse
import errno
import fcntl
import json
import os
import plistlib
import select
import struct
import subprocess
import sys
import termios
import time
import tty
from pathlib import Path

VENDOR = 0x1209
# console.rs RESTART and RESTART_BOOTLOADER: the lines, alone, that ask a phone in normal use to restart, as usual or
# into the bootloader.
RESTART = b'dross: restart\n'
RESTART_BOOTLOADER = b'dross: restart bootloader\n'
# descriptors.rs: PRODUCT_CONSOLE and PRODUCT_CONSOLE_AND_NETWORK. Both have the console at interfaces 0-1.
PRODUCTS = (0x0002, 0x0003)
KEPT = ['idVendor', 'idProduct', 'Device Speed', 'USBSpeed', 'locationID', 'USB Product Name', 'USB Vendor Name',
        'USB Serial Number', 'bcdDevice', 'bDeviceClass', 'kUSBCurrentConfiguration', 'sessionID']


def ioreg():
    """The USB devices macOS lists, with their children, as plist dicts."""
    out = subprocess.run(['ioreg', '-a', '-r', '-c', 'IOUSBHostDevice', '-l'], capture_output=True, timeout=10, check=True)
    return plistlib.loads(out.stdout) if out.stdout.strip() else []


def listing(lister):
    """The USB devices, or None when ioreg failed this time: it can exit 1 while a device is enumerating (a 6T boot lost
    its whole console log to that), so a failure is one more look, not the end."""
    try:
        return lister()
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired, plistlib.InvalidFileException, ValueError, OSError):
        return None


def callouts(entry):
    """Every /dev/cu.* below an IORegistry entry."""
    found = []
    if isinstance(entry, dict):
        if isinstance(entry.get('IOCalloutDevice'), str):
            found.append(entry['IOCalloutDevice'])
        for child in entry.get('IORegistryEntryChildren', []):
            found.extend(callouts(child))
    return found


def find(devices, vendor=VENDOR, products=PRODUCTS, serial=None):
    """(kept properties, callout paths) of the first matching device, or None. With `serial`, only the phone whose
    USB serial string is that."""
    for device in devices:
        if device.get('idVendor') == vendor and device.get('idProduct') in products \
                and (serial is None or device.get('USB Serial Number') == serial):
            kept = {k: device[k] for k in KEPT if k in device and isinstance(device[k], (int, str))}
            return kept, callouts(device)
    return None


def open_port(path):
    fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
    # open() raises DTR and the phone starts sending at once. tty.setraw's default TCSAFLUSH would discard what has
    # arrived since: console-1 lost its first 1020 bytes that way (results/oneplus-6/port-20261111/usb/console-1.log).
    try:
        tty.setraw(fd, termios.TCSANOW)
        try:
            # Opening raises DTR already; set it explicitly too, since the device holds its log until it sees DTR.
            fcntl.ioctl(fd, termios.TIOCMBIS, struct.pack('I', termios.TIOCM_DTR | termios.TIOCM_RTS))
        except (AttributeError, OSError):
            pass
    except BaseException:
        os.close(fd)
        raise
    return fd


def restart(wait, poll, lister, now, sleep, serial=None, request=RESTART):
    """Asks the phone to restart (`request`) and waits for it to leave the bus. Returns the exit status."""
    began = now()
    found = None
    while now() - began < wait:
        found = find(listing(lister) or [], serial=serial)
        if found and found[1]:
            break
        sleep(poll)
    if not found:
        print('usb_console: no Dross console device', file=sys.stderr)
        return 2
    if not found[1]:
        print('usb_console: the device has no serial port', file=sys.stderr)
        return 3
    try:
        fd = open_port(found[1][0])
        os.write(fd, request)
    except OSError as error:
        print(f'usb_console: could not write to {found[1][0]}: {error}', file=sys.stderr)
        return 3
    asked = now()
    left = False
    while now() - asked < 30:
        devices = listing(lister)
        if devices is not None and not find(devices, serial=serial):
            left = True
            break
        sleep(poll)
    try:
        os.close(fd)
    except OSError:
        pass
    print('usb_console: ' + ('the phone is restarting' if left else 'asked, but the device is still there after 30 s'),
          file=sys.stderr)
    return 0 if left else 4


def main(argv=None, lister=ioreg, now=time.monotonic, sleep=time.sleep, echo=sys.stdout):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--out', type=Path, help='new file for the console text')
    p.add_argument('--restart', action='store_true', help='ask a phone in normal use to restart, and wait for it to go')
    p.add_argument('--fastboot', action='store_true',
                   help='ask a phone in normal use to restart into its fastboot screen, and wait for it to go')
    p.add_argument('--serial', help="only the phone with this USB serial string: its own serial number, as adb and "
                   "fastboot show it. With two phones attached, name one")
    p.add_argument('--wait', type=float, default=180, help='seconds to wait for the device to appear')
    p.add_argument('--read', type=float, default=900, help='at most this many seconds of reading once the port is open')
    p.add_argument('--poll', type=float, default=0.2, help='seconds between looks at the USB tree')
    p.add_argument('--rejoin', type=float, default=20, help='seconds to wait for a device that left to come back')
    a = p.parse_args(argv)
    if a.restart and a.fastboot:
        p.error('--restart or --fastboot, not both')
    if a.restart or a.fastboot:
        return restart(min(a.wait, 10), a.poll, lister, now, sleep, a.serial, RESTART_BOOTLOADER if a.fastboot else RESTART)
    if a.out is None:
        p.error('--out is required to read the console')
    out = a.out.resolve()
    sidecar = out.with_name(out.name + '.json')
    if out.exists() or sidecar.exists():
        p.error(f'{out} or its record exists; give a new name')
    out.parent.mkdir(parents=True, exist_ok=True)
    began = now()
    stamp = lambda: round(now() - began, 3)
    record = {'vendor': f'{VENDOR:04x}', 'products': [f'{p:04x}' for p in PRODUCTS], 'started_unix': time.time(), 'events': []}
    note = lambda what, **more: record['events'].append({'t': stamp(), 'event': what, **more})

    def finish(status, reason):
        record.update(status=status, reason=reason, elapsed_s=stamp())
        sidecar.write_text(json.dumps(record, indent=1) + '\n')
        print(f'usb_console: {reason}; {record.get("bytes", 0)} bytes to {out}', file=sys.stderr)
        return status

    # macOS publishes the USB device, IOSerialBSDClient, and usable callout in separate
    # steps. Re-resolve the matching device/port after each transient open failure.
    # Never write a restart request on these retries: only the passive reader uses them.
    def try_port(path):
        try:
            return open_port(path)
        except OSError as e:
            if e.errno not in (errno.ENOENT, errno.ENXIO, errno.ENODEV, errno.EIO, errno.EBUSY):
                raise
            note('port not ready', path=path, errno=e.errno)
            return None

    fd = None
    out.write_bytes(b'')
    while now() - began < a.wait:
        devices = listing(lister)
        if devices is None:
            record['ioreg_failures'] = record.get('ioreg_failures', 0) + 1
        else:
            found = find(devices, serial=a.serial)
            if found:
                if 'device' not in record and not found[1]:
                    note('device', properties=found[0])
                record['device'] = found[0]
                if found[1]:
                    path = found[1][0]
                    note('port', path=path)
                    try:
                        fd = try_port(path)
                    except OSError as e:
                        return finish(3, f'could not open {path}: {e}')
                    if fd is not None:
                        break
        sleep(a.poll)
    if fd is None:
        if 'device' in record:
            return finish(3, 'device seen but no usable serial port before timeout')
        return finish(2, f'no {VENDOR:04x}:{"/".join(f"{p:04x}" for p in PRODUCTS)} device within {a.wait:g} s')
    note('opened')
    total, reason = 0, f'read for {a.read:g} s'
    opened = now()

    session = {'id': record['device'].get('sessionID')}

    def rejoin():
        """The open fd and path once the device has left the bus and come back, within --rejoin seconds (and --read); None
        if it does not. Coming back is a new enumeration: the device was seen gone, or macOS lists it under a new
        sessionID (a restarted dwc3d can be back on the bus between two looks). A port that closed while the device
        stayed is not a return."""
        left, gone = now(), False
        while now() - left < a.rejoin and now() - opened < a.read:
            devices = listing(lister)
            found = find(devices, serial=a.serial) if devices is not None else None
            gone |= devices is not None and found is None
            renewed = found is not None and session['id'] is not None and found[0].get('sessionID') != session['id']
            if (gone or renewed) and found and found[1]:
                path = found[1][0]
                new_fd = try_port(path)
                if new_fd is not None:
                    session['id'] = found[0].get('sessionID')
                    return new_fd, path
            sleep(a.poll)
        return None

    with out.open('ab') as text:
        while now() - opened < a.read:
            ready, _, _ = select.select([fd], [], [], 0.2)
            if not ready:
                continue
            try:
                chunk = os.read(fd, 65536)
            except BlockingIOError:
                continue
            except OSError as error:
                if error.errno not in (errno.ENXIO, errno.EIO, errno.ENODEV):
                    raise
                chunk, reason = None, 'the device left'
            if not chunk:
                reason = reason if chunk is None else 'the port closed'
                if a.rejoin > 0:
                    note('left', reason=reason)
                try:
                    os.close(fd)
                except OSError:
                    pass
                try:
                    back = rejoin() if a.rejoin > 0 else None
                except OSError as error:
                    fd, reason = None, f'could not reopen the console: {error}'
                    break
                if back is None:
                    fd = None
                    break
                fd, path = back
                record['rejoins'] = record.get('rejoins', 0) + 1
                note('rejoined', path=path)
                reason = f'read for {a.read:g} s'
                continue
            if total == 0:
                note('first text')
            total += len(chunk)
            text.write(chunk)
            text.flush()
            echo.write(chunk.decode('utf-8', 'replace'))
            echo.flush()
    if fd is not None:
        try:
            os.close(fd)
        except OSError:
            pass
    record['bytes'] = total
    note('closed', reason=reason)
    return finish(0 if total else 1, reason)


if __name__ == '__main__':
    sys.exit(main())
