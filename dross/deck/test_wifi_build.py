#!/usr/bin/env python3
"""CPU-only private-image packaging tests. All credential bytes are public fixtures."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import build



def fixture():
    value = bytearray(20)
    value[:12] = b'DWFI' + bytes([1, 1]) + b'US' + bytes([48, 4, 8, 0])
    return bytes(value) + b'IEEEpassword'


class WifiBuildTests(unittest.TestCase):
    def test_private_manifest_and_all_secret_containers_are_private(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            out = root / 'private'
            target = out / 'cargo'
            image = target / 'x86_64-unknown-uefi/release/dross-boot.efi'
            image.parent.mkdir(parents=True)
            image.write_bytes(b'public-test-image' + fixture())
            sentinel = root / 'outside'
            sentinel.write_bytes(b'unchanged')
            for name in ('bundle', 'DROSS.EFI', 'manifest.json'):
                (out / name).symlink_to(sentinel)
            files = {'dross.elf': b'public-test-kernel', 'wifi.credentials': fixture()}
            with patch.object(build, 'run'), contextlib.redirect_stdout(io.StringIO()):
                build.package(files, target, out, private_names=('wifi.credentials',))
            manifest = json.loads((out / 'manifest.json').read_text())
            self.assertEqual(manifest['wifi.credentials'], {'private': True})
            self.assertEqual(manifest['DROSS.EFI'], {'private': True})
            encoded = json.dumps(manifest)
            self.assertNotIn(hashlib.sha256(fixture()).hexdigest(), encoded)
            self.assertNotIn(hashlib.sha256(image.read_bytes()).hexdigest(), encoded)
            self.assertEqual(manifest['dross.elf']['sha256'], hashlib.sha256(files['dross.elf']).hexdigest())
            self.assertEqual(out.stat().st_mode & 0o777, 0o700)
            for name in ('bundle', 'DROSS.EFI', 'manifest.json'):
                self.assertEqual((out / name).stat().st_mode & 0o777, 0o600)
                self.assertFalse((out / name).is_symlink())
            self.assertEqual(image.stat().st_mode & 0o777, 0o600)
            self.assertEqual(sentinel.read_bytes(), b'unchanged')

    def test_wired_packaging_keeps_hash_manifest(self):
        with tempfile.TemporaryDirectory() as temporary:
            out = Path(temporary)
            target = out / 'cargo'
            image = target / 'x86_64-unknown-uefi/release/dross-boot.efi'
            image.parent.mkdir(parents=True)
            image.write_bytes(b'public-test-image')
            with patch.object(build, 'run'), contextlib.redirect_stdout(io.StringIO()):
                build.package({'dross.elf': b'kernel'}, target, out)
            manifest = json.loads((out / 'manifest.json').read_text())
            self.assertEqual(manifest['DROSS.EFI']['sha256'], hashlib.sha256(image.read_bytes()).hexdigest())
            self.assertNotIn('private', manifest['DROSS.EFI'])

    def test_private_target_cannot_escape_output_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with self.assertRaises(ValueError):
                build.package({'wifi.credentials': fixture()}, root / 'shared-cargo', root / 'private',
                              private_names=('wifi.credentials',))



if __name__ == '__main__':
    unittest.main()
