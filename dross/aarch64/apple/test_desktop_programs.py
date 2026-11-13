#!/usr/bin/env python3
"""desktop.py with a writable disk: shipped programs live there, served as `programs` and made before the launcher looks."""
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

BASE = '''channel seat
native virtiod @disk=disk @ethernet=ethernet
broker @services=view/desktop %rules/desktop=files:files
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
require fsready 60000 7265616479
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


class Programs(unittest.TestCase):
    def test_a_writable_disk_serves_shipped_programs(self):
        lines = configure(writable_root='/dross-m2/home', filesystem_uuid='5427c868-97ce-40d8-8ada-0cab94b35735').splitlines()
        fsd = next(line for line in lines if line.startswith('native fsd '))
        broker = next(line for line in lines if line.startswith('broker '))
        self.assertIn('%programs-root=/dross-m2/oscar', fsd.split())
        rules = next(w for w in broker.split() if w.startswith('%rules/desktop=')).split('=', 1)[1].split(',')
        self.assertIn('programs:files', rules)
        made = next(i for i, line in enumerate(lines)
                    if line.startswith(f'check /bin/busybox 0 mkdir -p /disk/dross-m2/oscar/bin/{desktop.PROTOCOL_VERSION} '))
        self.assertLess(lines.index('require fsready 60000 7265616479'), made)
        self.assertLess(made, next(i for i, line in enumerate(lines) if line.startswith('service oscar-launcher ')))

    def test_every_image_serves_the_programs_folder(self):
        # ship.py reaches every hallow image (the one desktop graph): the disk is writable and the folder served.
        text = configure()
        fsd = next(line for line in text.splitlines() if line.startswith('native fsd '))
        self.assertIn('%programs-root=/dross-m2/oscar', fsd.split())
        self.assertIn('%writable=1', fsd.split())
        launcher = next(line for line in text.splitlines() if line.startswith('service oscar-launcher '))
        self.assertIn(f'%shipped=/oscar/bin/{desktop.PROTOCOL_VERSION}/oscar-launcher', launcher.split())


if __name__ == '__main__':
    unittest.main()
