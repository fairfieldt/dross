#!/usr/bin/env python3
"""Canonical Wi-Fi builder checks; public fixtures only."""
import importlib.util
from pathlib import Path
import tempfile
import types
import unittest
from test_wifi_build import fixture

spec = importlib.util.spec_from_file_location('deck_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


class WifiBuilderTests(unittest.TestCase):
    def test_credentials_fail_closed_without_echoing_payload(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'wifi.credentials'
            path.write_bytes(fixture())
            path.chmod(0o600)
            desktop.validate_wifi_credentials(path)
            for offset, byte in [(4, 2), (6, ord('D')), (8, 52), (9, 0), (10, 7), (11, 1), (12, 1), (18, 1)]:
                data = bytearray(fixture())
                data[offset] = byte
                path.write_bytes(data)
                with self.assertRaises(ValueError) as error:
                    desktop.validate_wifi_credentials(path)
                self.assertNotIn('password', str(error.exception))
            path.write_bytes(fixture())
            path.chmod(0o644)
            with self.assertRaises(ValueError):
                desktop.validate_wifi_credentials(path)

    def test_exactly_one_driver_gets_the_ethernet_port(self):
        wired = desktop.network_driver_lines(types.SimpleNamespace(wifi_credentials=None))
        wifi = desktop.network_driver_lines(types.SimpleNamespace(wifi_credentials=Path('/private/profile')))
        self.assertEqual(sum('@ethernet=ethernet' in line for line in wired), 1)
        self.assertEqual(sum('@ethernet=ethernet' in line for line in wifi), 1)
        wired_usb = next(line for line in wired if line.startswith('native usbd '))
        wifi_usb = next(line for line in wifi if line.startswith('native usbd '))
        wifi_driver = next(line for line in wifi if line.startswith('native deck-wifi '))
        self.assertIn('@ethernet=ethernet', wired_usb)
        self.assertNotIn('@ethernet', wifi_usb)
        self.assertIn('%wifi-country=US %wifi-channel=48', wifi_driver)
        self.assertNotIn('/private/profile', '\n'.join(wifi))

    def test_bounded_session_uses_the_real_images_and_one_seat(self):
        line = desktop.session_check_line('GEOMETRY', 'ENVIRONMENT')
        self.assertTrue(line.startswith('native-check oscar-sessioncheck 0 '))
        self.assertEqual(line.count('@seat=input'), 1)
        self.assertNotIn('@+seat', line)
        for source, target in [('oscar-session', 'session'), ('oscar-terminal', 'terminal-image'),
                               ('oscar-windowd-gpu', 'windowd-gpu'), ('unix-terminal-bridge', 'terminal-bridge'),
                               ('NotoSans-Regular.ttf', 'file/NotoSans-Regular.ttf'),
                               ('NotoSansMono-Regular.ttf', 'file/NotoSansMono-Regular.ttf')]:
            self.assertIn(f'@module/{source}={target}', line)
        self.assertNotIn('power', line)
        self.assertTrue(line.endswith('GEOMETRY ENVIRONMENT'))

    def test_full_launcher_names_the_prepared_quake_directory(self):
        line = desktop.launcher_line(types.SimpleNamespace(data=False), '%VK_DRIVER_FILES=/x')
        self.assertIn('@launch=windowd', line)
        self.assertIn('@module/oscar-quake=module/oscar-quake', line)
        self.assertTrue(line.endswith('%VK_DRIVER_FILES=/x'))
        self.assertNotIn('pak', line)
        self.assertIn('%quake=/data/quake', line)
        on_the_disk = desktop.launcher_line(types.SimpleNamespace(data=True), '%VK_DRIVER_FILES=/x')
        self.assertIn('%quake=/data/quake', on_the_disk)
        self.assertTrue(on_the_disk.endswith('%VK_DRIVER_FILES=/x'))

    def test_wifi_remote_observation_is_finite_without_a_new_option(self):
        # Wired: one runner log poll (an SSH call of up to 8 s, then 2 s) must see the verdict before the reset.
        self.assertEqual(desktop.check_observation_ms(types.SimpleNamespace(wifi_credentials=None)), 20000)
        self.assertEqual(desktop.check_observation_ms(types.SimpleNamespace(wifi_credentials=Path('/private/profile'))), 120000)
        # Four45s graphics gates +45s PTY check +1.5s GPU startup +120s
        # observation fit the finite390s feeder, with43.5s margin.
        self.assertLess(4 * 45 + 45 + 1.5 + 120, 390)


if __name__ == '__main__':
    unittest.main()
