#!/usr/bin/env python3
"""usb_host.py against a fake USB tree and fake ifconfig, netstat, ping6 and ssh."""
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

import usb_host


def tree(bsd=None, product=0x0003):
    interface = {'IOObjectClass': 'IOUserEthernetInterface'}
    if bsd:
        interface['BSD Name'] = bsd
    phone = {'idVendor': 0x1209, 'idProduct': product, 'Device Speed': 2, 'USB Product Name': 'dross console and network',
             'IORegistryEntryChildren': [{'IOObjectClass': 'IOUSBHostInterface', 'IORegistryEntryChildren': [
                 {'IOObjectClass': 'AppleUserECM', 'IORegistryEntryChildren': [interface]}]}]}
    other = {'idVendor': 0x05ac, 'idProduct': 1, 'IORegistryEntryChildren': [{'BSD Name': 'en0'}]}
    return [other, phone]


IFCONFIG_UP = '''en9: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tether 06:64:72:6f:73:73
\tinet6 fe80::464:72ff:fe6f:7373%en9 prefixlen 64 scopeid 0x13
\tinet 169.254.12.34 netmask 0xffff0000 broadcast 169.254.255.255
\tstatus: active
'''
NETSTAT = '''Name       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll
en9        1500  <Link#19>   06:64:72:6f:73:73       40     0       5000       30     0       4000     0
'''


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
        self.out = Path(self.dir.name) / 'network.json'

    def tearDown(self):
        self.dir.cleanup()

    def test_parsers(self):
        self.assertEqual(usb_host.find(tree('en9'))[1], ['en9'])
        self.assertIsNone(usb_host.find(tree('en9', product=2)))
        two = tree('en9') + tree('en10')
        two[1]['USB Serial Number'], two[3]['USB Serial Number'] = '26f89353', '3563e30d'
        self.assertEqual(usb_host.find(two)[1], ['en9'])
        self.assertEqual(usb_host.find(two, '3563e30d')[1], ['en10'])
        self.assertIsNone(usb_host.find(two, 'other'))
        self.assertEqual(usb_host.interface_state(IFCONFIG_UP),
                         {'active': True, 'inet': '169.254.12.34', 'ether': '06:64:72:6f:73:73'})
        self.assertEqual(usb_host.counters(NETSTAT, 'en9'),
                         {'in_packets': 40, 'in_bytes': 5000, 'out_packets': 30, 'out_bytes': 4000})
        loopback = 'Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\nlo0 16384 <Link#1> 7 0 8 7 0 8 0\n'
        self.assertEqual(usb_host.counters(loopback, 'lo0')['in_packets'], 7)

    def test_each_phone_has_its_own_address_from_its_serial(self):
        # The pair descriptors.rs derives and tests for serial 3563e30d.
        self.assertEqual(usb_host.phone_mac('3563e30d'), '02:ba:00:4d:7b:61')
        self.assertEqual(usb_host.phone_ip6('3563e30d'), 'fe80::ba:ff:fe4d:7b61')
        self.assertNotEqual(usb_host.phone_ip6('3563e30d'), usb_host.phone_ip6('26f89353'))
        self.assertEqual(usb_host.link_local('02:64:72:6f:73:73'), usb_host.FIXED_PHONE_IP6)
        for other in [None, '', 'not a serial', 'x' * 33]:
            self.assertIsNone(usb_host.phone_ip6(other), other)
        # Whichever answers: the phone's own address, else the fixed one of an older image.
        asked = []
        own = lambda command, timeout: (asked.append(command[-1]) or (0 if 'fe80::ba:' in command[-1] else 1), '')
        self.assertEqual(usb_host.phone_address('en9', '3563e30d', own), 'fe80::ba:ff:fe4d:7b61')
        older = lambda command, timeout: (0 if usb_host.FIXED_PHONE_IP6 in command[-1] else 1, '')
        self.assertEqual(usb_host.phone_address('en9', '3563e30d', older), usb_host.FIXED_PHONE_IP6)
        self.assertIsNone(usb_host.phone_address('en9', '3563e30d', lambda command, timeout: (1, '')))

    def test_two_phones_each_get_their_own_address(self):
        runner, calls = self.fake_runner(address_after=10 ** 9)
        devices = tree('en9')
        devices[1]['USB Serial Number'] = '3563e30d'
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--hold', '5'], lister=lambda: devices,
                               runner=runner)
        self.assertEqual(status, 0)
        ssh = next(c for c in calls if c[0] == 'ssh')
        self.assertIn('root@fe80::ba:ff:fe4d:7b61%en9', ssh)
        self.assertEqual(json.loads(self.out.read_text())['phone_ip6'], 'fe80::ba:ff:fe4d:7b61')

    def fake_runner(self, address_after, ssh_ok=True):
        calls = []

        def runner(command, timeout):
            calls.append(command)
            if command[0] == 'ifconfig':
                text = IFCONFIG_UP if len([c for c in calls if c[0] == 'ifconfig']) > address_after else \
                    IFCONFIG_UP.replace('\tinet 169.254.12.34 netmask 0xffff0000 broadcast 169.254.255.255\n', '')
                return 0, text
            if command[0] == 'netstat':
                return 0, NETSTAT
            if command[0] == 'ping6':
                return 0, '2 packets transmitted, 2 packets received'
            if command[0] == 'ssh':
                return (0, 'Linux dross aarch64\ntick 0 12.3\ntick 1 17.3\nssh-ok\n') if ssh_ok else (255, 'Connection refused')
            raise AssertionError(command)
        return runner, calls

    def test_the_session_runs_over_ipv6_as_soon_as_ping6_answers(self):
        runner, calls = self.fake_runner(address_after=10 ** 9)
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--hold', '10', '--every', '5'],
                               lister=lambda: tree('en9'), runner=runner)
        self.assertEqual(status, 0)
        record = json.loads(self.out.read_text())
        self.assertEqual(record['interface'], 'en9')
        self.assertIsNone(record['first_inet_s'], 'no IPv4 needed')
        self.assertIn('ssh-ok', record['ssh'])
        ssh = next(c for c in calls if c[0] == 'ssh')
        self.assertIn('-6', ssh)
        self.assertIn('root@fe80::64:72ff:fe6f:7373%en9', ssh)
        self.assertIn('while [ $i -lt 2 ]', ssh[-1], 'two rounds of five seconds')
        self.assertIn('sleep 5', ssh[-1])
        self.assertNotIn('en0', json.dumps(record), 'no other device is recorded')

    def test_a_session_that_breaks_is_status_1(self):
        runner, _ = self.fake_runner(address_after=10 ** 9, ssh_ok=False)
        clock = Clock()
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--for', '3'], lister=lambda: tree('en9'),
                               runner=runner, now=clock.now, sleep=clock.sleep)
        self.assertEqual(status, 1)

    def test_shell_mode_opens_an_interactive_ssh_once_ping6_answers(self):
        runner, calls = self.fake_runner(address_after=10 ** 9)
        opened = []
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--shell'], lister=lambda: tree('en9'),
                               runner=runner, shell=lambda command: opened.append(command) or 0)
        self.assertEqual(status, 0)
        self.assertEqual(len(opened), 1)
        self.assertEqual(opened[0][-1], 'root@fe80::64:72ff:fe6f:7373%en9')
        self.assertIn('-t', opened[0])
        self.assertNotIn('BatchMode=yes', opened[0], 'interactive')
        self.assertFalse(any(c[0] == 'ssh' for c in calls), 'no scripted session')
        self.assertEqual(json.loads(self.out.read_text())['shell_status'], 0)

    def test_a_device_that_leaves_and_comes_back_is_found_again_and_the_session_tried_again(self):
        # dwc3d restarted on the phone: the interface goes, the device returns as en10, and a whole session runs then.
        state = {'gone': False, 'ifconfigs': 0, 'sessions': 0}
        calls = []

        def runner(command, timeout):
            calls.append(command)
            if command[0] == 'ifconfig':
                state['ifconfigs'] += 1
                if state['ifconfigs'] == 3:
                    state['gone'] = True
                if command[1] == 'en9' and state['gone']:
                    return 1, 'ifconfig: interface en9 does not exist'
                return 0, IFCONFIG_UP.replace('en9', command[1])
            if command[0] == 'netstat':
                return 0, NETSTAT
            if command[0] == 'ping6':
                return 0, '2 packets transmitted, 2 packets received'
            if command[0] == 'ssh':
                state['sessions'] += 1
                if state['sessions'] == 1:
                    while not state['gone']:
                        pass
                    return 255, 'tick 0 12.3\nConnection to fe80::64:72ff:fe6f:7373%en9 closed by remote host.'
                return 0, 'Linux dross aarch64\ntick 0 1.0\ntick 1 6.0\nssh-ok\n'
            raise AssertionError(command)

        looks = []

        def lister():
            looks.append(1)
            if not state['gone']:
                return tree('en9')
            # Off the bus for a few looks, then back with another interface name.
            return tree()[:1] if len(looks) % 50 < 3 else tree('en10')

        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--hold', '10', '--every', '5'],
                               lister=lister, runner=runner)
        self.assertEqual(status, 0)
        record = json.loads(self.out.read_text())
        self.assertEqual(record['rejoins'], 1)
        self.assertIn('ssh-ok', record['ssh'])
        self.assertIn('rejoined', [e['event'] for e in record['events']])
        last = [c for c in calls if c[0] == 'ssh'][-1]
        self.assertIn('root@fe80::64:72ff:fe6f:7373%en10', last)

    def test_rejoin_zero_ends_at_the_first_departure(self):
        runner, _ = self.fake_runner(address_after=10 ** 9)
        state = {'n': 0}

        def gone_runner(command, timeout):
            if command[0] == 'ifconfig':
                state['n'] += 1
                if state['n'] > 1:
                    return 1, 'gone'
            if command[0] == 'ssh':
                return 255, 'tick 0\nclosed'
            return runner(command, timeout)

        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--rejoin', '0', '--for', '5'],
                               lister=lambda: tree('en9'), runner=gone_runner)
        self.assertEqual(status, 1)
        self.assertNotIn('rejoins', json.loads(self.out.read_text()))

    def test_a_failing_ioreg_is_one_more_look(self):
        runner, _ = self.fake_runner(address_after=10 ** 9)
        calls = []

        def lister():
            calls.append(1)
            if len(calls) in (1, 2, 4):
                raise subprocess.CalledProcessError(1, ['ioreg'])
            return tree('en9' if len(calls) > 4 else None)

        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--hold', '5'], lister=lister, runner=runner)
        self.assertEqual(status, 0)
        self.assertEqual(json.loads(self.out.read_text())['ioreg_failures'], 3)

    def test_no_device_is_status_2(self):
        clock = Clock()
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--wait', '1'], lister=lambda: tree()[:1],
                               now=clock.now, sleep=clock.sleep)
        self.assertEqual(status, 2)

    def test_the_real_runner_bounds_a_hung_command(self):
        status, _ = usb_host.run(['sleep', '5'], 0.2)
        self.assertIsNone(status)
        self.assertEqual(usb_host.run(['true'], 5)[0], 0)


if __name__ == '__main__':
    unittest.main()
