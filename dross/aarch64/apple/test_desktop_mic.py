#!/usr/bin/env python3
"""desktop.py --mic-check: the AOP owner is started only on request, with the microphone grant and nothing else."""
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
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


class MicCheck(unittest.TestCase):
    def test_the_default_desktop_never_names_the_microphone_grant(self):
        # The kernel issues the AOP capsule only to a boot whose init.conf names it.
        self.assertNotIn('apple-aop', configure())

    def test_check_starts_one_owner_after_the_root_is_up(self):
        text = configure(mic_check=1500)
        [owner] = [l for l in text.splitlines() if 'apple-aop' in l]
        self.assertEqual(owner, 'native apple-aop @hardware/apple-aop=hardware %mode=check %ms=1500 %verbose=1')
        self.assertLess(text.index('native fsd '), text.index(owner))
        self.assertLess(text.index(owner), text.index('native oscar-session '))


if __name__ == '__main__':
    unittest.main()
