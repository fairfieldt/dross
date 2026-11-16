#!/usr/bin/env python3
"""desktop.py turns the VM desktop's Browser into the M2's: AGX grant, wired DNS, no CPU rendering."""
import importlib.util
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / 'rv64')]
spec = importlib.util.spec_from_file_location('apple_desktop', HERE / 'desktop.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)

BASE = '''channel seat
channel netadmin
channel resolver
native virtiod @disk=disk @ethernet=ethernet
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready @resolver=native/resolver %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %proxy=127.0.0.1:1055 %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window @resolver=grant/oscar-browser-window/resolver %gpu-software=1
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, 'terminal,browser', '/home', '5427c868-97ce-40d8-8ada-0cab94b35735', **options)


def line(text, prefix):
    [found] = [l for l in text.splitlines() if l.startswith(prefix)]
    return found


class Browser(unittest.TestCase):
    def test_agx_owner_and_grant(self):
        text = configure(browser_url='https://example.com/')
        launcher = line(text, 'service oscar-launcher ')
        self.assertIn(' @+agx=gpu', launcher)
        self.assertIn(' %browser-url=https://example.com/', launcher)
        self.assertIn('%start=terminal,browser', launcher)
        self.assertNotIn('gpu-software', launcher)
        self.assertNotIn('%proxy=', launcher)
        self.assertEqual(text.count('service apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve'), 1)
        self.assertLess(text.index('service apple-agxd '), text.index('native oscar-session '))
        self.assertIn('channel agx\n', text)
        self.assertLess(text.index('check /bin/busybox 0 sleep 10'), text.index('native oscar-session '))
        self.assertIn('\nreboot powersystem\n', text)

    def test_wired_link_takes_dhcp_under_the_machine_name(self):
        netd = line(configure(), 'native unix-netd ')
        # The address, router and DNS servers come from the leases: the image carries none.
        self.assertIn(' %dhcp=1 %hostname=hallow ', netd + ' ')
        self.assertIn(' %dhcp2=1', netd)
        for word in ('%ip=', '%prefix=', '%gateway=', '%dns-server=', '%router='):
            self.assertNotIn(word, netd)
        self.assertIn(' %hostname=hallow2', line(configure(hostname='hallow2'), 'native unix-netd '))
        # The soak's downloads leave by Wi-Fi: the wired lease's router goes unused.
        self.assertIn(' %router=0', line(configure(wifi_check='soak'), 'native unix-netd '))
        # The browser asks netd's net/resolve through the launcher, as every app does: no resolver of its own.
        self.assertNotIn('@resolver=native/resolver', netd)
        self.assertNotIn('grant/oscar-browser-window/resolver', line(configure(), 'service oscar-launcher '))

    def test_the_browser_draws_on_the_gpu(self):
        text = configure()
        self.assertIn('@+agx=gpu', line(text, 'service oscar-launcher '))
        self.assertNotIn('gpu-software', text)


if __name__ == '__main__':
    unittest.main()
