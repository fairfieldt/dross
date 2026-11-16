#!/usr/bin/env python3
"""Webb3 client routes emitted by the shared Deck/Mac builder."""
import importlib.util
import ipaddress
from pathlib import Path
import types
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('deck_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def desktop_lines(module, **options):
    """A desktop image's init.conf lines from desktop_conf, for a Deck unless `profile` says otherwise."""
    fields = dict(profile='deck', address=ipaddress.IPv4Interface('192.168.0.206/24'), gateway=ipaddress.IPv4Address('192.168.0.1'),
                  display_core=False, wifi_credentials=None, sd_data=False, source_sha='a' * 40, check=False, bench=False,
                  s3_cycles=None, webb3=module.WEBB3_SERVER, webb3_at=None, proxy=None, data=True, trashcan=None,
                  trashcan_in_place=False)
    fields.update(options)
    with patch.object(module, 'native_gpu_grants', return_value='@acpi-vfct=vfct'):
        return module.desktop_conf(types.SimpleNamespace(**fields))


def launcher(module, **options):
    return next(line for line in desktop_lines(module, **options) if line.startswith('service oscar-launcher ')) + ' '


class Webb3BuilderTests(unittest.TestCase):
    def test_default_uses_tailnet_https_without_provisioning_a_key(self):
        line = launcher(desktop)
        self.assertIn('%webb3=webb3.tdf.sh:443 ', line)
        self.assertNotIn('%webb3-at=', line)
        # No proxy: netd resolves the name and tailscale0 reaches it.
        self.assertNotIn('%proxy=', line)
        # The CA roots come from the resource service (its tls-roots asset), not a grant.
        self.assertNotIn('grant/oscar-webb3/ca', line)
        self.assertIn('%asset-sha256/tls-roots=', line)
        self.assertNotIn('grant/oscar-webb3/key', line)

    def test_explicit_listener_and_proxy_overrides_are_preserved(self):
        args = types.SimpleNamespace(webb3='webb3.tdf.sh:8789',
                                     webb3_at='192.168.0.199:8789', proxy='127.0.0.1:1055')
        line = launcher(desktop, **vars(args))
        self.assertIn('%webb3=webb3.tdf.sh:8789 ', line)
        self.assertIn('%webb3-at=192.168.0.199:8789 ', line)
        self.assertIn('%proxy=127.0.0.1:1055 ', line)
        self.assertEqual(line.count('%proxy='), 1)
        self.assertNotIn('%webb3=webb3.tdf.sh:443 ', line)


if __name__ == '__main__':
    unittest.main()
