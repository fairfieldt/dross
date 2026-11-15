#!/usr/bin/env python3
"""Host tests: every handle name an image's init.conf asks for has a kernel grant, and the kernel builds its grants
from the one table. irq-quiet-1 and led-1 failed on the phone with "no free end of channel resource/... and no handle of
that name" because the control grants lacked the duplicate right init needs; these tests catch a missing grant, a
renamed grant, a program asking for a name no image provides, and a kernel that hand-writes grants again."""
import json
from pathlib import Path
import re
import subprocess
import sys
import unittest

HERE = Path(__file__).parent
ROOT = HERE.parents[1]
TABLE = (ROOT / 'driver/qcom-spmi/src/grants.rs').read_text()
KERNEL = (ROOT / 'dross/kernel/src/platform/aarch64/qcom.rs').read_text()
SPEC = json.loads((HERE / 'buttonscheck/grants.json').read_text())
BUILD = HERE / 'buttonscheck/build_image.py'
MAX_HANDLES = 64
KERNEL_NAMES = re.findall(r'name: "([^"]+)"', TABLE)


def config(mode):
    out = subprocess.run([sys.executable, str(BUILD), '--mode', mode, '--config-only', '--stock', '/dev/null', '--mainline', '/dev/null',
                          '--out', '/nonexistent/out', '--record', '/nonexistent/record.json'], check=True, capture_output=True, text=True)
    return out.stdout


class Grants(unittest.TestCase):
    def test_table_names_are_unique(self):
        self.assertEqual(len(KERNEL_NAMES), len(set(KERNEL_NAMES)))
        self.assertEqual(len(KERNEL_NAMES), 16)

    def test_every_init_conf_handle_has_a_kernel_grant(self):
        for mode in SPEC['program']:
            text = config(mode)
            handles = re.findall(r'@([^=\s]+)=([^\s]+)', text)
            self.assertTrue(handles, mode)
            for source, dest in handles:
                self.assertEqual(source, dest, mode)
                self.assertIn(source, KERNEL_NAMES, f'{mode}: init.conf names {source}, which the kernel never grants')
            self.assertIn(f'%mode={mode}', text)
            self.assertIn(f'phone-{SPEC["program"][mode]} ', text)

    def test_json_lists_match_the_generated_config(self):
        for mode, names in SPEC['grants'].items():
            self.assertEqual(sorted(re.findall(r'@([^=\s]+)=', config(mode))), sorted(names), mode)

    def test_every_name_a_program_asks_for_is_given_by_the_modes_that_run_it(self):
        for program in ['buttonscheck', 'indicatorcheck', 'pmiccheck', 'buttonsd']:
            source = (HERE / program / 'src/main.rs').read_text()
            asked = set(re.findall(r'"((?:resource|hardware)/[a-z0-9-]+)"', source)) - {'hardware/qcom-tlmm-gpio'}
            modes = [m for m, p in SPEC['program'].items() if p == program]
            provided = set().union(*(SPEC['grants'][m] for m in modes))
            for name in asked:
                self.assertIn(name, KERNEL_NAMES, f'{program} asks for {name}')
            # Names the program asks for only in some modes must be given in at least one mode; the irq and control
            # names must be given in every mode that uses them.
            self.assertTrue(asked <= provided, f'{program}: {asked - provided}')

    def test_tlmm_page_names_the_program_builds_are_all_granted(self):
        source = (HERE / 'buttonscheck/src/main.rs').read_text()
        self.assertIn('"hardware/qcom-tlmm-gpio"', source)
        pins = [int(x) for x in re.search(r'const PINS: \[u64; 4\] = \[([0-9, ]+)\]', source).group(1).split(',')]
        for mode, names in SPEC['grants'].items():
            if SPEC['program'][mode] == 'buttonscheck':
                for pin in pins:
                    self.assertIn(f'hardware/qcom-tlmm-gpio{pin}', names, mode)

    def test_irq_modes_get_every_irq_handle_the_program_binds(self):
        for mode in ['irq-quiet', 'irq-keys', 'irq-slider']:
            for name in ['resource/qcom-keys-irq-control', 'resource/qcom-spmi-irq', 'resource/qcom-tlmm-irq']:
                self.assertIn(name, SPEC['grants'][mode])
        for mode in ['unattended', 'keys', 'slider']:
            self.assertNotIn('resource/qcom-keys-irq-control', SPEC['grants'][mode])
        self.assertIn('resource/qcom-vibra-control', SPEC['grants']['vibra'])
        self.assertNotIn('resource/qcom-vibra-control', SPEC['grants']['irq-keys'])

    def test_kernel_builds_its_grants_from_the_table_not_by_hand(self):
        self.assertIn('qcom_spmi::grants', KERNEL)
        self.assertIn('grants::GRANTS', KERNEL)
        for name in KERNEL_NAMES:
            self.assertNotIn(name.split('/')[1], KERNEL, f'qcom.rs spells {name} by hand')
        # Every right the table can carry reaches the entry, including the duplicate right init needs.
        for flag in ['grants::DUPLICATE', 'grants::TRANSFER', 'grants::READ', 'grants::WRITE', 'grants::MAP']:
            self.assertRegex(KERNEL, re.escape(flag) + r' != 0 \{ rights::')

    def test_the_platform_bootstrap_is_not_limited_to_one_message(self):
        # One channel message carries at most MSG_HANDLES handles. The kernel writes the collection through
        # devices.rs `collection`, which says how many grants there are and sends the rest in continuation messages,
        # and init reads until it has them all (user/init/src/platform.rs), so a grant past 64 is not lost.
        abi = (ROOT / 'dross/abi/src/lib.rs').read_text()
        self.assertEqual(int(re.search(r'pub const MSG_HANDLES: usize = (\d+);', abi).group(1)), MAX_HANDLES)
        self.assertIn('devices::collection(', KERNEL)
        devices = (ROOT / 'dross/kernel/src/platform/aarch64/devices.rs').read_text()
        self.assertIn('platform-handles {}', devices)
        init = (ROOT / 'dross/user/init/src/platform.rs').read_text()
        self.assertIn('"platform-handles "', init)
        self.assertGreater(len(re.findall(r'grants\.push\(', KERNEL)), 10)
        self.assertRegex(KERNEL, r'bootstrap handles')

if __name__ == '__main__':
    unittest.main()
