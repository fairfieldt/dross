#!/usr/bin/env python3
"""Check the production Bluetooth grant on both phone image profiles."""
from pathlib import Path
import sys
import unittest

import shell_image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'user/init/tools'))
import init_conf_check  # noqa: E402


class BluetoothGrants(unittest.TestCase):
    def test_only_btd_receives_the_power_and_exact_uart_resources(self):
        for board in shell_image.PANEL:
            for probe in (None, 30_000):
                with self.subTest(board=board, probe=probe):
                    label = f'{board} probe={probe}'
                    config = shell_image.configuration(board, probe, bluetooth=True)
                    self.assertEqual(init_conf_check.check(config, label), [])
                    lines = [line.split() for line in config.splitlines() if 'resource/qcom-bt-' in line]
                    self.assertEqual(len(lines), 1)
                    self.assertEqual(lines[0][:2], ['service', 'btd'])
                    self.assertEqual(
                        {arg for arg in lines[0] if arg.startswith('@resource/')},
                        {'@resource/qcom-bt-power=resource/qcom-bt-power',
                         '@resource/qcom-bt-uart=resource/qcom-bt-uart'},
                    )
                    self.assertNotIn('resource/qcom-bt-', shell_image.configuration(board, probe))


if __name__ == '__main__':
    unittest.main()
