#!/usr/bin/env python3
"""Webb3 client routes emitted by the shared Deck/Mac builder."""
import importlib.util
from pathlib import Path
import types
import unittest

spec = importlib.util.spec_from_file_location('deck_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


class Webb3BuilderTests(unittest.TestCase):
    def test_default_uses_tailnet_https_without_provisioning_a_key(self):
        line = desktop.launcher_line(types.SimpleNamespace(), '')
        self.assertIn('%webb3=webb3.tdf.sh:443 ', line)
        self.assertNotIn('%webb3-at=', line)
        self.assertNotIn('%proxy=', line)
        self.assertIn('grant/oscar-webb3/ca', line)
        self.assertNotIn('grant/oscar-webb3/key', line)

    def test_explicit_listener_and_proxy_overrides_are_preserved(self):
        args = types.SimpleNamespace(webb3='webb3.tdf.sh:8789',
                                     webb3_at='192.168.0.199:8789', proxy='127.0.0.1:1055')
        line = desktop.launcher_line(args, '')
        self.assertIn('%webb3=webb3.tdf.sh:8789 ', line)
        self.assertIn('%webb3-at=192.168.0.199:8789 ', line)
        self.assertIn('%proxy=127.0.0.1:1055 ', line)
        self.assertNotIn('%webb3=webb3.tdf.sh:443 ', line)


if __name__ == '__main__':
    unittest.main()
