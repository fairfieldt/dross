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


class BootRequest(unittest.TestCase):
    def test_all_resolved_qualification_graphs_ask_for_one_owner(self):
        for mode in SPEC['program']:
            built = config(mode)
            request = spmi.boot_request('\n'.join(built), {'spmid', f'phone-{SPEC["program"][mode]}'})
            self.assertEqual(request, bytes.fromhex('0000000100000001'), mode)

    def test_dormant_module_comment_and_similar_service_keep_legacy(self):
        for text in ('sleep 3000\nreboot', '# ' + spmi.owner_line(), 'service spmid-check'):
            self.assertIsNone(spmi.boot_request(text, {'spmid', 'spmid-check'}))

    def test_reordered_grants_and_an_alias_keep_the_wired_owner(self):
        grants = spmi.owner_line().split()[2:]
        text = 'service spmid %service=phone-pmic ' + ' '.join(reversed(grants))
        self.assertEqual(spmi.boot_request(text, {'spmid'}), spmi.OWNER_REQUEST)

    def test_wrong_holder_incomplete_duplicate_and_shadowed_grants_are_refused(self):
        owner = spmi.owner_line()
        grant = owner.split()[-1]
        miswired = [
            owner.replace('service spmid', 'service spmid-check'),
            owner.replace('service spmid', 'native spmid'),
            'service spmid',
            owner.rsplit(' ', 1)[0],
            f'{owner} {grant}',
            f'{owner}\n{owner}',
            f'{owner}\nnative check {grant}',
            f'broker {grant}\n{owner}',
            f'channel {spmi.OWNER_GRANTS[0]}\n{owner}',
            f'{owner} %end-stop=1',
            f'{owner} %unix=$default',
            f'{owner} @{spmi.OWNER_GRANTS[0]}=other',
            owner.replace(grant, '@foreign=' + spmi.OWNER_GRANTS[-1]),
        ]
        for graph in miswired:
            with self.subTest(graph=graph), self.assertRaises(ValueError):
                spmi.boot_request(graph, {'spmid', 'spmid-check'})
        with self.assertRaises(ValueError):
            spmi.boot_request(owner, {'spmid-check'})


if __name__ == '__main__':
    unittest.main()
