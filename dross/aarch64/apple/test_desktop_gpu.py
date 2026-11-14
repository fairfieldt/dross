#!/usr/bin/env python3
"""desktop.py --windowd-gpu: the session composes on the AGX, through DCP's scanout when --dcp is given."""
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
channel netadmin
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


def line(text, prefix):
    [found] = [l for l in text.splitlines() if l.startswith(prefix)]
    return found


class GpuCompositor(unittest.TestCase):
    def test_session_spawns_the_gpu_compositor_with_its_own_connection(self):
        text = configure(agx=True, windowd_gpu=True)
        session = line(text, 'native oscar-session ')
        self.assertIn(' @module/oscar-windowd-gpu=module/oscar-windowd-gpu', session)
        self.assertIn(' @+agx=gpu', session)
        self.assertIn(' %windowd=native', session)
        # Without DCP it copies to the boot framebuffer: no scanout channel anywhere.
        self.assertNotIn('scanout', text)
        self.assertLess(text.index('service apple-agxd '), text.index('native oscar-session '))

    def test_with_dcp_it_draws_into_the_scanout_surface(self):
        text = configure(agx=True, windowd_gpu=True, dcp='%iomfb=1')
        dcpd = line(text, 'service apple-dcpd ')
        self.assertLessEqual({'%iomfb=1', '@scanout=scanout', '@dcpready=ready'}, set(dcpd.split()))
        self.assertIn('channel scanout\n', text)
        self.assertIn('channel dcpready\n', text)
        self.assertIn(' @scanout=scanout', line(text, 'native oscar-session '))
        # The session's scanout acquire waits only 2 s; it starts once dcpd serves.
        self.assertLess(text.index('require dcpready 30000 7265616479'), text.index('native oscar-session '))
        self.assertLess(text.index('service apple-dcpd '), text.index('require dcpready '))

    def test_gpu_programs_get_the_driver_module_with_their_connections(self):
        text = configure(agx=True, windowd_gpu=True, vkcheck=True, vulkan_driver=True)
        grant = ' @module/vulkan-honeykrisp=vulkan-driver'
        for prefix in ['native oscar-session ', 'native-check oscar-vkcheck ', 'service oscar-launcher ']:
            found = line(text, prefix)
            self.assertIn(' @+agx=gpu', found)
            self.assertIn(grant, found)
        self.assertEqual(text.count(grant), 3)
        self.assertIn(' %vulkan-driver=vulkan-honeykrisp', line(text, 'service oscar-launcher '))
        self.assertNotIn('vulkan-driver', configure(agx=True, windowd_gpu=True))

    def test_default_desktop_is_unchanged(self):
        for options in [{}, {'agx': True}, {'agx': True, 'dcp': ''}]:
            text = configure(**options)
            self.assertNotIn('oscar-windowd-gpu', text)
            self.assertNotIn('%windowd=native', text)
            self.assertNotIn('scanout', text)
            self.assertNotIn('dcpready', text)

    def test_vkcheck_runs_once_the_agx_owner_starts(self):
        text = configure(agx=True, vkcheck=True)
        self.assertEqual(text.count('native-check oscar-vkcheck 0 @+agx=gpu'), 1)
        self.assertLess(text.index('service apple-agxd '), text.index('native-check oscar-vkcheck '))
        self.assertLess(text.index('native-check oscar-vkcheck '), text.index('native oscar-session '))
        with self.assertRaises(ValueError):
            configure(vkcheck=True)

    def test_observe_keeps_the_machine_up_after_the_session(self):
        text = configure(observe=20)
        self.assertTrue(text.endswith('reboot powersystem\nsleep 20000\n'))
        self.assertTrue(configure().endswith('reboot powersystem\n'))

    def test_the_gpu_compositor_needs_the_agx_owner(self):
        with self.assertRaises(ValueError):
            configure(windowd_gpu=True)


if __name__ == '__main__':
    unittest.main()
