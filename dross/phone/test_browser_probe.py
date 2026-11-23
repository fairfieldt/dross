"""Saved-console checks; these tests neither need nor access a device."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('probe', Path(__file__).with_name('browser-probe.py'))
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


class Console(unittest.TestCase):
    epoch = '1795390489'
    boot = '[ 1.0] boot: UTC epoch 1795390489 from bundle\n'
    armed = '[ 2.0] qcom-probe-guard: armed fixed15/18; only completed touch polls pet, for 60 s\n'
    usb = '[ 3.0] qcom-usb: session of 180000 ms allowed: pets only while host frames move\n'

    def test_one_boot(self):
        probe.check_console(self.boot + self.armed + self.usb, self.epoch)

    def test_rejects_incomplete_wrong_or_mixed_boot(self):
        good = self.boot + self.armed + self.usb
        for log in ('', self.boot, good + self.boot, good.replace(self.epoch, '1794770246'),
                    self.armed + self.boot + self.usb, good.replace('180000', '30000'),
                    good + '[ 4.0] qcom-probe-guard: normal use: no guard\n',
                    good.replace('qcom-probe-guard: armed', 'echo: qcom-probe-guard: armed')):
            with self.subTest(log=log), self.assertRaises(probe.Failed):
                probe.check_console(log, self.epoch)
