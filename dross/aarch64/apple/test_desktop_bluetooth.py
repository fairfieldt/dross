#!/usr/bin/env python3
"""desktop.py --bluetooth: the Wi-Fi owner gets the Bluetooth firmware module; the module's layout."""
import importlib.util
import ipaddress
from pathlib import Path
import struct
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / 'rv64')]
spec = importlib.util.spec_from_file_location('apple_desktop', HERE / 'desktop.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
import bluetooth_firmware

BASE = '''channel seat
native virtiod @disk=disk @ethernet=ethernet
broker @services=view/desktop %rules/desktop=files:files
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window
service oscar-tray @tray=tray @trayview=services
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'), ipaddress.IPv4Address('192.168.0.1'),
                                 ipaddress.IPv4Address('192.168.0.1'), 'terminal', **options)


def line(text, prefix):
    [found] = [l for l in text.splitlines() if l.startswith(prefix)]
    return found


def owner(**options):
    return line(configure(**options), 'service apple-pcie-link ')


class Bluetooth(unittest.TestCase):
    def test_owner_gets_only_the_channel_and_the_driver_its_own_service_line(self):
        # Bluetooth is in every image, with Wi-Fi (the same chip): no option leaves it out.
        text = configure()
        self.assertIn('@btowner=bluetooth', owner().split())
        daemon = line(text, 'service apple-bluetoothd ')
        self.assertEqual(daemon.split()[2:], ['@resource/apple-bluetooth-cfg=cfg', '@resource/apple-bluetooth-bar2=bar2',
                                              '@resource/apple-bluetooth-bar0=bar0', '@resource/apple-bluetooth-data=data',
                                              '@btowner=owner', '@/usr/lib/dross/firmware/bluetooth-4387.bin=firmware',
                                              '@btadmin=services', '@btstore=store', '@seat=seat',
                                              '%width=$display-width', '%height=$display-height'])
        self.assertNotIn('bluetooth-control-check', text)

    def test_the_seat_has_one_sender_more_with_bluetooth_and_its_receiver_last(self):
        text = configure()
        self.assertIn('channel seat 4\n', text)
        self.assertNotIn('channel seat +', text)
        lines = text.splitlines()
        self.assertEqual(len([w for l in lines for w in l.split() if w == '@seat=seat']), 4)
        # The session takes the seat last: init gives the last taker the receiving end.
        self.assertEqual([l.split()[1] for l in lines if '@seat=' in l][-1], 'oscar-session')
        # A feature's `channel NAME +K` adds to the platform's line, and only to one that exists.
        senders = desktop.desktop_graph.senders
        self.assertEqual(senders(['channel seat 3', 'channel x', 'channel seat +1', 'channel x +2']), ['channel seat 4', 'channel x 3'])
        self.assertEqual(senders(['channel seat 3']), ['channel seat 3'])
        with self.assertRaises(ValueError):
            senders(['channel seat +1'])

    def test_paired_devices_live_in_a_private_store_on_the_system_disk(self):
        text = configure()
        self.assertIn('channel btstore\n', text)
        brokers = ' '.join(l for l in text.splitlines() if l.startswith('broker ')).split()
        self.assertIn('@btstore=view/btstore', brokers)
        self.assertIn('%rules/btstore=bluetooth:files', brokers)
        system = line(text, 'native fsd @+sysdisk=block ')
        self.assertIn('%bluetooth-root=/bluetooth', system.split())
        self.assertIn('%private-only=1', system.split())
        # Only the Bluetooth owner's view names the store.
        self.assertEqual([w for w in brokers if 'bluetooth:files' in w], ['%rules/btstore=bluetooth:files'])

    def test_programs_reach_the_service_through_the_desktop_view_and_the_check_through_its_own(self):
        text = configure(bluetooth_check=True)
        for channel in ('btowner', 'btadmin', 'btcheck'):
            self.assertIn(f'channel {channel}\n', text)
        brokers = ' '.join(l for l in text.splitlines() if l.startswith('broker ')).split()
        for word in ('@btadmin=admin/bluetooth', '@btcheck=view/btcheck', '%rules/btcheck=bluetooth/control:bluetooth'):
            self.assertIn(word, brokers)
        # Settings' `bluetooth` reach: the launcher connects through the desktop view.
        desktop = next(w for w in brokers if w.startswith('%rules/desktop='))
        self.assertIn('bluetooth/control:bluetooth', desktop.split('=', 1)[1].split(','))
        self.assertNotIn('btcheck', configure())
        self.assertEqual(line(text, 'native bluetooth-control-check ').split()[2:], ['@btcheck=view', '%mode=read'])

    def test_module_holds_exactly_one_bin_and_one_ptb(self):
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            (d / 'BCM4387C2_24.1_PCIE_macOS_HokkaidoES2_CLPC_OS_USI_20260204.bin').write_bytes(b'F' * 37)
            (d / 'BCM4387C2_Final_PCIE_macOS_HokkaidoES2_CLPC_OS_USI_K_R_2021.ptb').write_bytes(b'P' * 5)
            (d / 'BCM4387C2_24.1_PCIE_macOS_MaldivesES2_CLPC_3ANT_OS_USI_20260204.bin').write_bytes(b'X')
            data, record = bluetooth_firmware.module(d)
            self.assertEqual(data[:12], b'DBLUE001' + struct.pack('<I', 2))
            entries = [struct.unpack_from('<III', data, 12 + 12 * i) for i in range(2)]
            self.assertEqual([(k, data[o:o + n]) for k, o, n in entries], [(1, b'F' * 37), (2, b'P' * 5)])
            self.assertEqual(sorted(v['bytes'] for v in record.values()), [5, 37])
            (d / 'BCM4387C2_25.0_PCIE_macOS_HokkaidoES2_CLPC_OS_USI_20270101.bin').write_bytes(b'Y')
            with self.assertRaises(ValueError):
                bluetooth_firmware.module(d)


if __name__ == '__main__':
    unittest.main()
