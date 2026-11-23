#!/usr/bin/env python3
"""usb_console.py against a fake USB tree and a pseudo-terminal standing in for the phone's port."""
import errno
import io
import json
import subprocess
import os
import pty
import select
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from pathlib import Path

import usb_console


def tree(port=None, vendor=0x1209, product=0x0002):
    """What `ioreg -a -r -c IOUSBHostDevice -l` gives: another device first, then the phone with its ACM children."""
    serial = {'IOObjectClass': 'IOSerialBSDClient'}
    if port:
        serial['IOCalloutDevice'] = port
    phone = {
        'idVendor': vendor, 'idProduct': product, 'Device Speed': 2, 'USB Product Name': 'dross console',
        'USB Serial Number': '0264726F7373', 'IOPowerManagement': {'CurrentPowerState': 2},
        'IORegistryEntryChildren': [
            {'IOObjectClass': 'IOUSBHostInterface', 'IORegistryEntryChildren': [{'IOObjectClass': 'AppleUSBACMControl'}]},
            {'IOObjectClass': 'IOUSBHostInterface', 'IORegistryEntryChildren': [
                {'IOObjectClass': 'AppleUSBACMData', 'IORegistryEntryChildren': [serial]}]},
        ],
    }
    other = {'idVendor': 0x046d, 'idProduct': 0x085c, 'USB Product Name': 'a camera', 'USB Serial Number': 'XYZ'}
    return [other, phone]


class Clock:
    def __init__(self):
        self.t = 0.0

    def now(self):
        return self.t

    def sleep(self, seconds):
        self.t += seconds


class Test(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.out = Path(self.dir.name) / 'console.log'

    def tearDown(self):
        self.dir.cleanup()

    def record(self):
        return json.loads(self.out.with_name('console.log.json').read_text())

    def test_finds_only_the_dross_device_and_its_port(self):
        kept, ports = usb_console.find(tree('/dev/cu.usbmodem1'))
        self.assertEqual(ports, ['/dev/cu.usbmodem1'])
        self.assertEqual(kept['USB Product Name'], 'dross console')
        self.assertNotIn('IOPowerManagement', kept)
        self.assertIsNone(usb_console.find(tree('/dev/cu.x', product=0x0001)), 'the network alone has no console')
        # The console and network device of network-image-1 (network-boot-1: the tool waited for 0002 only).
        self.assertEqual(usb_console.find(tree('/dev/cu.usbmodem1', product=0x0003))[1], ['/dev/cu.usbmodem1'])

    def test_no_device_ends_at_the_wait_with_status_2(self):
        clock = Clock()
        status = usb_console.main(['--out', str(self.out), '--wait', '1'], lister=lambda: tree()[:1],
                                  now=clock.now, sleep=clock.sleep)
        self.assertEqual(status, 2)
        record = self.record()
        self.assertNotIn('device', record)
        self.assertNotIn('a camera', json.dumps(record), 'no other device is recorded')

    def test_a_device_without_a_port_is_status_3(self):
        clock = Clock()
        status = usb_console.main(['--out', str(self.out), '--wait', '1'], lister=lambda: tree(None),
                                  now=clock.now, sleep=clock.sleep)
        self.assertEqual(status, 3)
        self.assertEqual(self.record()['device']['Device Speed'], 2)

    def test_reads_the_text_until_the_device_leaves(self):
        master, slave = pty.openpty()
        path = os.ttyname(slave)
        lines = b'[    1.000000] qcom-probe-guard: armed\n[    9.100000] dwc3d: usb: configured hs=1\n'
        polls = []

        def lister():
            polls.append(1)
            return tree(path if len(polls) > 2 else None)

        def phone():
            time.sleep(0.3)
            os.write(master, lines[:30])
            time.sleep(0.1)
            os.write(master, lines[30:])
            time.sleep(0.3)
            os.close(master)

        threading.Thread(target=phone, daemon=True).start()
        echo = io.StringIO()
        status = usb_console.main(['--out', str(self.out), '--wait', '5', '--read', '5', '--poll', '0.01', '--rejoin', '0'],
                                  lister=lister, echo=echo)
        os.close(slave)
        self.assertEqual(status, 0)
        self.assertEqual(self.out.read_bytes(), lines)
        self.assertEqual(echo.getvalue(), lines.decode())
        record = self.record()
        self.assertEqual(record['bytes'], len(lines))
        self.assertEqual([e['event'] for e in record['events']], ['device', 'port', 'opened', 'first text', 'closed'])
        self.assertIn(record['reason'], ['the device left', 'the port closed'])

    def test_a_device_that_leaves_and_comes_back_is_read_on_into_the_same_file(self):
        # dwc3d restarted on the phone: the port goes, the device is off the bus for a moment, then back with a new port.
        first_master, first_slave = pty.openpty()
        second_master, second_slave = pty.openpty()
        state = {'phase': 0}

        def lister():
            return [tree(os.ttyname(first_slave)), tree()[:1], tree(os.ttyname(second_slave))][state['phase']]

        def phone():
            time.sleep(0.2)
            os.write(first_master, b'run 1\n')
            time.sleep(0.2)
            state['phase'] = 1
            os.close(first_master)
            time.sleep(0.3)
            state['phase'] = 2
            time.sleep(0.3)
            os.write(second_master, b'run 2\n')
            time.sleep(0.3)
            os.close(second_master)

        threading.Thread(target=phone, daemon=True).start()
        status = usb_console.main(['--out', str(self.out), '--wait', '5', '--read', '4', '--poll', '0.01', '--rejoin', '1'],
                                  lister=lister, echo=io.StringIO())
        os.close(first_slave)
        os.close(second_slave)
        self.assertEqual(status, 0)
        self.assertEqual(self.out.read_bytes(), b'run 1\nrun 2\n')
        record = self.record()
        self.assertEqual(record['rejoins'], 1)
        events = [e['event'] for e in record['events']]
        self.assertEqual(events[:5], ['port', 'opened', 'first text', 'left', 'rejoined'])

    def test_a_device_back_between_two_looks_is_known_by_its_new_session(self):
        # A restarted dwc3d can leave and rejoin the bus between two ioreg looks: the same device, a new sessionID.
        first_master, first_slave = pty.openpty()
        second_master, second_slave = pty.openpty()
        state = {'phase': 0}

        def lister():
            if state['phase'] == 0:
                device = tree(os.ttyname(first_slave))
                device[1]['sessionID'] = 1
            else:
                device = tree(os.ttyname(second_slave))
                device[1]['sessionID'] = 2
            return device

        def phone():
            time.sleep(0.2)
            os.write(first_master, b'run 1\n')
            time.sleep(0.2)
            state['phase'] = 1
            os.close(first_master)
            time.sleep(0.3)
            os.write(second_master, b'run 2\n')
            time.sleep(0.3)
            os.close(second_master)

        threading.Thread(target=phone, daemon=True).start()
        status = usb_console.main(['--out', str(self.out), '--wait', '5', '--read', '3', '--poll', '0.01', '--rejoin', '1'],
                                  lister=lister, echo=io.StringIO())
        os.close(first_slave)
        os.close(second_slave)
        self.assertEqual(status, 0)
        self.assertEqual(self.out.read_bytes(), b'run 1\nrun 2\n')
        self.assertEqual(self.record()['rejoins'], 1)

    def test_published_port_that_is_not_openable_yet_is_retried(self):
        # Re-resolve the device on every poll rather than retrying a stale path.
        clock = Clock()
        master, slave = pty.openpty()
        path = os.ttyname(slave)
        os.write(master, b'boot ok\n')
        paths = iter(['/dev/cu.stale', path])
        real = usb_console.open_port
        def open_it(p):
            if p != path:
                raise OSError(errno.ENXIO, 'port not ready')
            return real(p)
        try:
            with patch.object(usb_console, 'open_port', side_effect=open_it):
                rc = usb_console.main(['--out', str(self.out), '--read', '0', '--wait', '2'],
                                      lister=lambda: tree(next(paths)), now=clock.now, sleep=clock.sleep)
            self.assertEqual(rc, 1)  # opened; zero read budget
            self.assertEqual([e.get('path') for e in self.record()['events'] if e['event'] == 'port'],
                             ['/dev/cu.stale', path])
            self.assertIn('opened', [e['event'] for e in self.record()['events']])
        finally:
            os.close(master)
            os.close(slave)

    def test_text_sent_before_the_port_is_set_raw_is_kept(self):
        # The phone sends as soon as open() raises DTR, before the tool changes the line settings.
        master, slave = pty.openpty()
        os.write(master, b'first line\n')
        time.sleep(0.05)
        fd = usb_console.open_port(os.ttyname(slave))
        time.sleep(0.05)
        try:
            self.assertEqual(os.read(fd, 100), b'first line\n')
        finally:
            for f in (fd, slave, master):
                os.close(f)
        # TCSAFLUSH would discard it (on a pty it first waits for the echo to drain, so check the mode itself).
        modes = []
        real = usb_console.tty.setraw
        usb_console.tty.setraw = lambda fd, when: modes.append(when)
        try:
            master, slave = pty.openpty()
            os.close(usb_console.open_port(os.ttyname(slave)))
            os.close(slave)
            os.close(master)
        finally:
            usb_console.tty.setraw = real
        self.assertEqual(modes, [usb_console.termios.TCSANOW])

    def test_a_failing_ioreg_is_one_more_look(self):
        master, slave = pty.openpty()
        path = os.ttyname(slave)
        calls = []

        def lister():
            calls.append(1)
            if len(calls) <= 3:
                raise subprocess.CalledProcessError(1, ['ioreg'])
            return tree(path, product=0x0003)

        def phone():
            time.sleep(0.3)
            os.write(master, b'line\n')
            time.sleep(0.2)
            os.close(master)

        threading.Thread(target=phone, daemon=True).start()
        status = usb_console.main(['--out', str(self.out), '--wait', '5', '--read', '5', '--poll', '0.01'],
                                  lister=lister, echo=io.StringIO())
        os.close(slave)
        self.assertEqual(status, 0)
        self.assertEqual(self.out.read_bytes(), b'line\n')
        self.assertEqual(self.record()['ioreg_failures'], 3)

    def test_restart_writes_the_request_and_waits_for_the_device_to_leave(self):
        for flag, request in [('--restart', b'dross: restart\n'), ('--fastboot', b'dross: restart bootloader\n')]:
            master, slave = pty.openpty()
            path = os.ttyname(slave)
            heard = []

            def lister():
                # The phone leaves the bus once it has read the request.
                ready, _, _ = select.select([master], [], [], 0)
                if ready:
                    heard.append(os.read(master, 64))
                return tree(None)[:1] if heard else tree(path)

            status = usb_console.main([flag, '--poll', '0.01'], lister=lister)
            os.close(slave)
            os.close(master)
            self.assertEqual(status, 0)
            self.assertEqual(b''.join(heard), request)
            self.assertFalse(self.out.exists())

    def test_restart_and_fastboot_are_one_request(self):
        with self.assertRaises(SystemExit):
            usb_console.main(['--restart', '--fastboot'], lister=lambda: [])

    def test_restart_with_no_device_is_status_2_and_writes_nothing(self):
        status = usb_console.main(['--restart', '--wait', '0.2', '--poll', '0.01'], lister=lambda: tree()[:1])
        self.assertEqual(status, 2)

    def test_serial_names_one_of_two_phones(self):
        master, slave = pty.openpty()
        other_master, other_slave = pty.openpty()
        heard = []

        def phone(path, serial):
            entry = tree(path)[1]
            entry['USB Serial Number'] = serial
            return entry

        def lister():
            ready, _, _ = select.select([master, other_master], [], [], 0)
            for fd in ready:
                heard.append((fd == master, os.read(fd, 64)))
            # The phone asked leaves; the other stays on the bus throughout.
            asked = [] if heard else [phone(os.ttyname(slave), '3563e30d')]
            return [tree()[0], phone(os.ttyname(other_slave), '26f89353'), *asked]

        status = usb_console.main(['--restart', '--serial', '3563e30d', '--poll', '0.01'], lister=lister)
        for fd in [slave, master, other_slave, other_master]:
            os.close(fd)
        self.assertEqual(status, 0)
        self.assertEqual(heard, [(True, b'dross: restart\n')])
        self.assertEqual(usb_console.main(['--restart', '--serial', 'nobody', '--wait', '0.2', '--poll', '0.01'],
                                          lister=lambda: tree('/dev/null')), 2)

    def test_never_overwrites_a_record(self):
        self.out.write_text('kept')
        with self.assertRaises(SystemExit):
            usb_console.main(['--out', str(self.out)], lister=lambda: [])
        self.assertEqual(self.out.read_text(), 'kept')


if __name__ == '__main__':
    unittest.main()
