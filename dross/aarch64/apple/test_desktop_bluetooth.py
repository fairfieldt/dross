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
channel netadmin
native virtiod @disk=disk @ethernet=ethernet
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
broker @netadmin=admin/net %rules/desktop=files:files
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home
sleep 604800000
reboot
'''


def owner(**options):
    text = desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'), ipaddress.IPv4Address('192.168.0.1'),
                                 ipaddress.IPv4Address('192.168.0.1'), 'terminal', **options)
    [found] = [l for l in text.splitlines() if l.startswith('native apple-pcie-link ')]
    return found


class Bluetooth(unittest.TestCase):
    def test_owner_gets_the_firmware_only_with_bluetooth(self):
        self.assertNotIn('btfirmware', owner(wifi=True))
        with_bluetooth = owner(wifi=True, bluetooth=True)
        self.assertEqual(with_bluetooth, owner(wifi=True) + ' @/usr/lib/dross/firmware/bluetooth-4387.bin=btfirmware')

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
