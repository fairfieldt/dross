#!/usr/bin/env python3
"""Check the qualification image's private endpoint routes and hardware grants."""
import json
from pathlib import Path
import re
import subprocess
import sys
import unittest

import spmi

HERE = Path(__file__).parent
ROOT = HERE.parents[1]
TABLE = (ROOT / 'driver/qcom-spmi/src/grants.rs').read_text()
KERNEL = (ROOT / 'dross/kernel/src/platform/aarch64/qcom.rs').read_text()
SPEC = json.loads((HERE / 'buttonscheck/grants.json').read_text())
BUILD = HERE / 'buttonscheck/build_image.py'


def config(mode):
    result = subprocess.run([sys.executable, str(BUILD), '--mode', mode, '--config-only', '--stock', '/dev/null',
                             '--mainline', '/dev/null', '--out', '/nonexistent/out', '--record', '/nonexistent/record.json'],
                            check=True, capture_output=True, text=True)
    return result.stdout.splitlines()


def grants(line):
    return set(re.findall(r'@([^=\s]+)=', line))


class Grants(unittest.TestCase):
    def test_every_owner_grant_is_published_by_kernel(self):
        table = set(re.findall(r'name: "([^"]+)"', TABLE))
        direct = set(re.findall(r'description.push_str\("@([^\\]+)\\n"\)', KERNEL))
        self.assertEqual((set(spmi.OWNER_GRANTS) - direct) - table, set())
        self.assertIn('grants::OWNER', KERNEL)
        self.assertIn('devices::collection(description,grants,"Qualcomm")', KERNEL)

    def test_only_spmid_gets_arbiter_grants_and_every_client_gets_its_endpoint(self):
        table = set(re.findall(r'name: "([^"]+)"', TABLE))
        for mode, supplied in SPEC['grants'].items():
            lines = config(mode)
            owner = next(line for line in lines if line.startswith('service spmid '))
            checker = next(line for line in lines if line.startswith('native-check '))
            clients = {g for g in supplied if g.startswith('spmi-')}
            self.assertEqual(grants(owner), set(spmi.OWNER_GRANTS) | clients, mode)
            self.assertEqual(grants(checker), set(supplied), mode)
            self.assertFalse(set(spmi.OWNER_GRANTS) & grants(checker), mode)
            self.assertEqual(set(supplied) - clients - {'resource/qcom-key-wait'} - table, set(), mode)
            self.assertEqual({line.split()[1] for line in lines if line.startswith('channel ')}, clients, mode)

    def test_key_variants_keep_the_probe_guard_and_irq_checks_keep_only_keys_irq_endpoint(self):
        for mode, supplied in SPEC['grants'].items():
            if SPEC['program'][mode] in ('buttonscheck', 'buttonsd'):
                self.assertIn('resource/qcom-key-wait', supplied, mode)
                self.assertIn('spmi-keys', supplied, mode)
                self.assertEqual('spmi-keys-irq' in supplied, mode.startswith('irq-'), mode)
                for pin in [24, 52, 124, 126]:
                    self.assertIn(f'hardware/qcom-tlmm-gpio{pin}', supplied, mode)
            if mode.startswith('irq-'):
                self.assertIn('resource/qcom-tlmm-irq', supplied, mode)
            if mode == 'inventory':
                self.assertIn('spmi-inventory', supplied)
            if mode == 'vibra':
                self.assertIn('spmi-vibra', supplied)


if __name__ == '__main__':
    unittest.main()
