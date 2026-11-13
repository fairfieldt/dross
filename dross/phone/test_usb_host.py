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
        self.assertEqual(usb_host.interface_state(IFCONFIG_UP),
                         {'active': True, 'inet': '169.254.12.34', 'ether': '06:64:72:6f:73:73'})
        self.assertEqual(usb_host.counters(NETSTAT, 'en9'),
                         {'in_packets': 40, 'in_bytes': 5000, 'out_packets': 30, 'out_bytes': 4000})
        loopback = 'Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\nlo0 16384 <Link#1> 7 0 8 7 0 8 0\n'
        self.assertEqual(usb_host.counters(loopback, 'lo0')['in_packets'], 7)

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
                return (0, 'Linux dross aarch64\n0\nssh-ok\n') if ssh_ok else (255, 'Connection refused')
            raise AssertionError(command)
        return runner, calls

    def test_ssh_runs_once_macos_gives_an_address(self):
        runner, calls = self.fake_runner(address_after=3)
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--for', '20'], lister=lambda: tree('en9'),
                               runner=runner)
        self.assertEqual(status, 0)
        record = json.loads(self.out.read_text())
        self.assertEqual(record['interface'], 'en9')
        self.assertEqual(record['host_ip'], '169.254.12.34')
        self.assertTrue(record['ether_matches'])
        self.assertIn('ssh-ok', record['ssh'])
        ssh = next(c for c in calls if c[0] == 'ssh')
        self.assertIn('169.254.12.34', ssh, 'bound to the interface address macOS gave')
        self.assertIn('root@169.254.64.2', ssh)
        self.assertTrue(any(c[0] == 'ping6' and c[-1] == 'fe80::64:72ff:fe6f:7373%en9' for c in calls))
        self.assertNotIn('en0', json.dumps(record), 'no other device is recorded')

    def test_frames_without_an_address_are_status_1(self):
        runner, _ = self.fake_runner(address_after=10 ** 9)
        clock = Clock()
        status = usb_host.main(['--out', str(self.out), '--key', '/k', '--for', '3'], lister=lambda: tree('en9'),
                               runner=runner, now=clock.now, sleep=clock.sleep)
        self.assertEqual(status, 1)
        self.assertIsNone(json.loads(self.out.read_text())['first_inet_s'])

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
