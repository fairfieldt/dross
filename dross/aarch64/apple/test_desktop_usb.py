#!/usr/bin/env python3
"""desktop.py's USB services: one watcher of the port controllers, and an owner for each USB-C port."""
import importlib.util
import ipaddress
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / 'rv64')]
spec = importlib.util.spec_from_file_location('apple_desktop', HERE / 'desktop.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
spec = importlib.util.spec_from_file_location('usb_throughput', HERE / 'usb-throughput.py')
throughput = importlib.util.module_from_spec(spec)
spec.loader.exec_module(throughput)

BASE = '''channel seat
channel netadmin
native virtiod @disk=disk @ethernet=ethernet
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window
sleep 604800000
reboot
'''


class UsbPorts(unittest.TestCase):
    def setUp(self):
        self.text = desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'), ipaddress.IPv4Address('192.168.0.1'),
                                          ipaddress.IPv4Address('192.168.0.1'), 'terminal')
        self.usb = [l for l in self.text.splitlines() if l.startswith('service apple-usbd ')]

    def test_watcher_then_port_1_then_port_0(self):
        watcher, one, zero = self.usb
        self.assertEqual(watcher, 'service apple-usbd %service=apple-usbd-pd @hardware/apple-typec=pd @typec0=port0 @typec1=port1')
        self.assertNotIn('native apple-usbd ', self.text)
        for index, owner in ((1, one), (0, zero)):
            for grant in (f'@resource/apple-usb-{index}-mmio=resource/mmio', f'@resource/apple-usb-{index}-irq=resource/irq',
                          f'@resource/apple-usb-{index}-dma=resource/dma', f'@hardware/apple-usb-{index}-phy=phy',
                          f'@typec{index}=typec', f'%port={index}', f'%base=$apple-usb-{index}-base',
                          f'%device=$apple-usb-{index}-dma', f'%service=apple-usbd-port{index}'):
                self.assertIn(f' {grant} ', owner + ' ')
            # Never the other port's grants.
            self.assertNotIn(f'apple-usb-{1 - index}-', owner)
            self.assertNotIn(f'@typec{1 - index}=', owner)

    def test_only_port_1_serves_the_disk_and_network(self):
        _, one, zero = self.usb
        self.assertIn(' @disk=block @ethernet=ethernet @seat=seat ', one)
        self.assertNotIn('%idle=', one)
        self.assertNotIn('@disk=', zero)
        self.assertNotIn('@ethernet=', zero)
        # The loader's port is not touched until it hosts something.
        self.assertIn(' @seat=seat ', zero)
        self.assertIn(' %idle=wait ', zero)

    def test_channels_have_an_end_for_each_user(self):
        # Seat: both ports, the internal keyboard and trackpad, and Bluetooth's keyboards and mice write; the display
        # server reads.
        self.assertIn('channel seat 4\n', self.text)
        self.assertEqual(self.text.count('@seat=seat'), 4)
        for name in ('typec0', 'typec1'):
            self.assertIn(f'channel {name}\n', self.text)
            self.assertEqual(self.text.count(f'@{name}='), 2)


class Throughput(unittest.TestCase):
    def test_interval_is_between_the_guest_stamps(self):
        text = 'USBT net0 12.50\nUSBT net-status 0\nUSBT net1 14.75\nUSBT disk0 14.75\n'
        self.assertEqual(throughput.interval(text, 'net'), 2.25)
        self.assertIsNone(throughput.interval(text, 'disk'))
        self.assertIsNone(throughput.interval('', 'net'))


if __name__ == '__main__':
    unittest.main()
