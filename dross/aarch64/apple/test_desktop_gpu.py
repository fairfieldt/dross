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
native oscar-launcher @services=services %start=terminal %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window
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
        text = configure()
        session = line(text, 'native oscar-session ')
        self.assertIn(' @module/oscar-windowd-gpu=module/oscar-windowd-gpu', session)
        self.assertIn(' @+agx=gpu', session)
        self.assertIn(' %windowd=native', session)
        # The display service is in every image: the compositor draws into its scanout surface.
        self.assertIn(' @scanout=scanout', session)
        self.assertLess(text.index('service apple-agxd '), text.index('native oscar-session '))

    def test_with_dcp_it_draws_into_the_scanout_surface(self):
        text = configure(dcp='%iomfb=1')
        dcpd = line(text, 'service apple-dcpd ')
        self.assertLessEqual({'%iomfb=1', '@scanout=scanout', '@dcpready=ready'}, set(dcpd.split()))
        self.assertIn('channel scanout\n', text)
        self.assertIn('channel dcpready\n', text)
        self.assertIn(' @scanout=scanout', line(text, 'native oscar-session '))
        # The session's scanout acquire waits only 2 s; it starts once dcpd serves.
        self.assertLess(text.index('require dcpready 30000 7265616479'), text.index('native oscar-session '))
        self.assertLess(text.index('service apple-dcpd '), text.index('require dcpready '))

    def test_gpu_programs_get_the_driver_module_with_their_connections(self):
        text = configure(vkcheck=True)
        grant = ' @module/vulkan-honeykrisp=vulkan-driver'
        for prefix in ['native oscar-session ', 'native-check oscar-vkcheck ', 'service oscar-launcher ']:
            found = line(text, prefix)
            self.assertIn(' @+agx=gpu', found)
            self.assertIn(grant, found)
        self.assertEqual(text.count(grant), 3)
        self.assertIn(' %vulkan-driver=vulkan-honeykrisp', line(text, 'service oscar-launcher '))

    def test_every_image_runs_the_gpu_and_no_software_gl(self):
        # No option turns the GPU off: the AGX owner, its driver module and the compositor on it are in every image.
        for options in [{}, {'dcp': '%iomfb=1'}, {'wifi_check': 'read'}, {'boot_update': True}]:
            text = configure(**options)
            self.assertEqual(text.count('service apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve'), 1)
            self.assertIn(' @module/oscar-windowd-gpu=module/oscar-windowd-gpu', line(text, 'native oscar-session '))
            self.assertIn(' %vulkan-driver=vulkan-honeykrisp', line(text, 'service oscar-launcher '))
            for word in ['LIBGL_ALWAYS_SOFTWARE', 'GALLIUM_DRIVER', 'softpipe', 'gpu-software']:
                self.assertNotIn(word, text)
        for option in ['agx', 'windowd_gpu', 'vulkan_driver', 'quake', 'wifi', 'audio', 'mic', 'camera', 'camera_test', 'bluetooth']:
            with self.assertRaises(TypeError):
                configure(**{option: False})

    def test_the_browser_is_found_in_the_programs_pack(self):
        # A packed base (aarch64/build-desktop.py) carries the browser in launcher-programs.pack; its launcher line names
        # only the browser's asset grants. main() refuses a base for which this is false.
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as directory:
            pack = Path(directory) / desktop.desktop_graph.PROGRAMS_PACK
            pack.write_bytes(desktop.desktop_graph.pack({'oscar-browser-window': b'\x7fELF', 'oscar-notepad': b'\x7fELF'}))
            self.assertTrue(desktop.carries({desktop.desktop_graph.PROGRAMS_PACK: pack}, 'oscar-browser-window'))
            pack.write_bytes(desktop.desktop_graph.pack({'oscar-notepad': b'\x7fELF'}))
            self.assertFalse(desktop.carries({desktop.desktop_graph.PROGRAMS_PACK: pack}, 'oscar-browser-window'))
        # A launcher line with only the assets' checks, as a real packed base has, renders: the launcher takes the
        # assets themselves from the resource service.
        base = BASE.replace(' @module/oscar-browser-window=module/oscar-browser-window',
                            ' %asset-bytes/tls-roots=1 %asset-sha256/tls-roots=00')
        self.assertIn('%asset-bytes/tls-roots=1 %asset-sha256/tls-roots=00', desktop.configuration(
            base, ipaddress.IPv4Interface('192.168.0.206/24'), ipaddress.IPv4Address('192.168.0.1'),
            ipaddress.IPv4Address('192.168.0.1'), 'terminal'))

    def test_vkcheck_runs_once_the_agx_owner_starts(self):
        text = configure(vkcheck=True)
        self.assertEqual(text.count('native-check oscar-vkcheck 0 @+agx=gpu'), 1)
        self.assertLess(text.index('service apple-agxd '), text.index('native-check oscar-vkcheck '))
        self.assertLess(text.index('native-check oscar-vkcheck '), text.index('native oscar-session '))
        self.assertNotIn('oscar-vkcheck', configure())

    def test_observe_keeps_the_machine_up_after_the_session(self):
        text = configure(observe=20)
        self.assertTrue(text.endswith('reboot powersystem\nsleep 20000\n'))
        self.assertTrue(configure().endswith('reboot powersystem\n'))


if __name__ == '__main__':
    unittest.main()
