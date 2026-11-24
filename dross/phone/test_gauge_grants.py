#!/usr/bin/env python3
"""Host tests: the 6T image's qcom-gauged line asks only for what the kernel publishes for the pack gauge
(kernel/src/platform/aarch64/qcom.rs, qcom_gauge_power.rs), the service asks only for what the line gives it, the line
is an init service that passes init_conf_check, powerd gets the other end of its channel, and the OnePlus 6 image has
none of it."""
from pathlib import Path
import re
import sys
import unittest

HERE = Path(__file__).parent
DROSS = HERE.parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(DROSS / 'user/init/tools'))
import init_conf_check  # noqa: E402
import shell_image  # noqa: E402

KERNEL = (DROSS / 'kernel/src/platform/aarch64/qcom.rs').read_text()
SERVICE = (DROSS / 'user/qcom-gauged/src/main.rs').read_text()
NAMES = {'resource/qcom-gauge-power', 'resource/qcom-gauge-se', 'hardware/qcom-tlmm-gpio55', 'hardware/qcom-tlmm-gpio56'}
VALUES = {'qcom-gauge-se-base', 'qcom-gauge-se-size'}


def configurations(board):
    for probe in (None, 30000):
        yield f'{board} probe={probe}', shell_image.configuration(board, probe)


def matching(text, start):
    return [l for l in text.splitlines() if l.startswith(start)]


class GaugeGrants(unittest.TestCase):
    def test_the_line_asks_for_the_gauge_grants_and_the_service_only_for_the_lines(self):
        for label, text in configurations('fajita'):
            [gauged] = matching(text, 'service qcom-gauged ')
            handles = dict(re.findall(r'@\+?([^=\s]+)=([^\s]+)', gauged))
            self.assertEqual(set(handles) - {'pack-gauge'}, NAMES, label)
            for source, dest in handles.items():
                self.assertEqual(source, dest, label)
            line_values = dict(re.findall(r'%([^=\s]+)=\$([^\s]+)', gauged))
            self.assertEqual(set(line_values.values()), VALUES, label)
            asked = set(re.findall(r'"((?:resource|hardware)/[a-z0-9-]+)"', SERVICE)) | {'pack-gauge'}
            self.assertEqual(asked, set(handles.values()), label)
            self.assertIn('boot.handle("pack-gauge")', SERVICE)
            for value in re.findall(r'value_u64\("([a-z-]+)"\)', SERVICE):
                self.assertIn(value, line_values, label)

    def test_powerd_holds_the_other_end_and_both_are_services(self):
        for label, text in configurations('fajita'):
            self.assertEqual(init_conf_check.check(text, label), [], label)
            self.assertEqual(len(matching(text, 'channel pack-gauge')), 1, label)
            [powerd] = matching(text, 'service powerd ')
            self.assertIn('@pack-gauge=pack-gauge', powerd.split(), label)
            # Stopped before every restart, so it can put the charge watchdog back (fajita_charge.rs quiesce).
            self.assertIn('%end-stop=1', powerd.split(), label)
            self.assertEqual(sum(row.split().count('@pack-gauge=pack-gauge') for row in text.splitlines()), 2, label)
            self.assertNotIn('native qcom-gauged', text)
            # The gauge's service starts before powerd asks it anything.
            rows = text.splitlines()
            self.assertLess(rows.index(matching(text, 'service qcom-gauged ')[0]), rows.index(powerd), label)

    def test_the_oneplus_6_image_has_no_gauge_service_or_channel(self):
        for label, text in configurations('enchilada'):
            self.assertEqual(init_conf_check.check(text, label), [], label)
            self.assertNotIn('qcom-gauge', text, label)
            self.assertNotIn('pack-gauge', text, label)

    def test_the_kernel_publishes_these_names(self):
        if 'qcom-gauge-power' not in KERNEL:
            self.skipTest('the kernel lane (qcom_gauge_power.rs) is not in this tree')
        start = KERNEL.index('qcom-gauge-power')
        block = KERNEL[KERNEL.rindex('match', 0, start):]
        block = block[:block.index('Err(error)')]
        published = {'resource/' + n for n in re.findall(r'(?:power_authority|physical)\([^"]*"([^"]+)"', block)}
        se = re.search(r'physical\([^"]*"([^"]+)"', block).group(1)
        self.assertEqual({f'{se}-base', f'{se}-size'}, VALUES)
        if '@hardware/qcom-tlmm-gpio{pin}' in block:
            published.update({'hardware/qcom-tlmm-gpio55', 'hardware/qcom-tlmm-gpio56'})
        self.assertEqual(published, NAMES)


if __name__ == '__main__':
    unittest.main()
