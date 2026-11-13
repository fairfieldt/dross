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
broker @services=view/desktop %rules/desktop=files:files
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


class Mic(unittest.TestCase):
    def test_the_default_desktop_never_names_the_microphone_grant(self):
        # The kernel issues the AOP capsule only to a boot whose init.conf names it.
        text = configure()
        self.assertNotIn('apple-aop', text)
        self.assertNotIn('microphone', text)

    def test_service_starts_one_owner_with_the_broker_admin_and_both_rules(self):
        text = configure(mic=True)
        [owner] = [l for l in text.splitlines() if 'apple-aop' in l]
        self.assertEqual(owner, 'native apple-aop @!hardware/apple-aop=hardware @micadmin=services')
        self.assertLess(text.index('native fsd '), text.index(owner))
        self.assertLess(text.index(owner), text.index('native oscar-session '))
        [broker] = [l for l in text.splitlines() if l.startswith('broker ')]
        self.assertIn('%rules/desktop=microphone:microphone,microphone/state:microphone,power:power,files:files', broker)
        self.assertIn(' @micadmin=admin/microphone', broker)
        self.assertIn('channel micadmin\n', text)
        self.assertNotIn('mic-service-check', text)

    def test_check_measures_directly_and_through_a_view_and_proves_a_plain_view_is_refused(self):
        text = configure(mic=True, mic_check=1500)
        self.assertIn('native apple-aop @!hardware/apple-aop=hardware @micadmin=services %mode=check %ms=1500 %verbose=1\n', text)
        self.assertIn('native mic-service-check @miccheck=view @micdenied=denied %ms=1500\n', text)
        [broker] = [l for l in text.splitlines() if l.startswith('broker ')]
        self.assertIn('@miccheck=view/miccheck %rules/miccheck=microphone:microphone,microphone/state:microphone', broker)
        self.assertIn('@micdenied=view/micdenied %rules/micdenied=files:files,net/connect:network', broker)


if __name__ == '__main__':
    unittest.main()
