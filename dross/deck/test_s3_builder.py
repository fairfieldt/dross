#!/usr/bin/env python3
"""The --s3-cycles builder against the current Deck check config: every power channel lands on its one line."""
import importlib.util
from pathlib import Path
import tempfile
import types
import unittest

spec = importlib.util.spec_from_file_location('deck_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def args(firmware, s3_cycles=None):
    return types.SimpleNamespace(
        profile='deck', firmware=firmware, check=True, s3_cycles=s3_cycles, display_core=True,
        data=False, sd_data=False, wifi_credentials=None, six=False, quake_data=None, proxy=None, webb3_at=None,
        webb3=desktop.WEBB3_SERVER, source_sha='0' * 40)


class S3BuilderTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.firmware = Path(self.temporary.name)
        for name in desktop.FW_NAMES:
            (self.firmware / f'vangogh_{name}.bin').write_bytes(b'fw')

    def tearDown(self):
        self.temporary.cleanup()

    def test_s3_config_grants_every_power_channel_on_the_current_base_config(self):
        conf = desktop.deck_conf(args(self.firmware, s3_cycles=3))
        def one(prefix, grant):
            lines = [line for line in conf if line.startswith(prefix) and grant in line]
            self.assertEqual(len(lines), 1, f'{prefix!r} with {grant!r}')
            return lines[0]
        one('native gpud ', '@gpu-supervisor=supervisor')
        one('native usbd ', '@usb-power0=power')
        one('native usbd ', '@usb-power1=power')
        one('native deck-input ', '@touch-power=power')
        for channel in ['pcid-power', 'acpi-power', 'gpu-supervisor', 'usb-power0', 'usb-power1', 'touch-power',
                        'window-power', 'storage-ready', 'platform-ready']:
            self.assertEqual(conf.count(f'channel {channel}'), 1, channel)
        powerd = one('native powerd ', '%deck-s3-cycles=3')
        for grant in ['@touch-power=touch', '@window-power=window', '@gpu-supervisor=gpu', '@usb-power0=usb0',
                      '@usb-power1=usb1', '@acpi-power=acpi', '@pcid-power=pci-power', '@resource/system=system']:
            self.assertIn(grant, powerd)
        one('native acpid ', '@acpi-power=control')
        self.assertEqual(conf[-2], 'reboot')
        require = one('require platform-ready ', b'powerd s3 ready\n'.hex())
        self.assertLess(conf.index(powerd), conf.index(require))
        self.assertFalse(any(line.startswith('native system-pmcheck ') for line in conf))

    def test_check_config_has_no_power_channels(self):
        conf = '\n'.join(desktop.deck_conf(args(self.firmware)))
        for absent in ['-power=', 'supervisor', 'system-pmcheck', 'deck-s3-cycles', 'deck-park', 'pcid-power']:
            self.assertNotIn(absent, conf)

    def test_check_image_takes_dhcp_under_the_machine_name(self):
        [netd] = [line for line in desktop.deck_conf(args(self.firmware)) if line.startswith('native unix-netd ')]
        self.assertTrue(netd.endswith(' %dhcp=1 %hostname=deck'), netd)
        self.assertIn('dropbear -F -s -r /etc/dropbear/hostkey -p 22', '\n'.join(desktop.deck_conf(args(self.firmware))))


if __name__ == '__main__':
    unittest.main()
