"""deck_install.py: the EFI replacement it sends to SteamOS, run against a temporary ESP; no device needed."""
import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import struct
import tempfile
import textwrap
import unittest
import uuid
from unittest.mock import patch

import deck_install
from boot_return_policy import freeze, key


def b64(data):
    return base64.b64encode(data).decode()


def sd_entry(path='\\EFI\\DROSS\\SD-PRODUCTION.EFI'):
    """A load option as the Deck's captured full-path Dross SD entry is: the SD ESP's GPT partition, then a file."""
    hd = struct.pack('<BBHIQQ', 4, 1, 42, 1, 2048, 4194304) + uuid.UUID('bd10c55e-79cb-4482-acd2-1ff9d69b9c21').bytes_le + b'\x02\x02'
    name = path.encode('utf-16le') + b'\0\0'
    file = struct.pack('<BBH', 4, 4, 4 + len(name)) + name
    paths = hd + file + bytes.fromhex('7fff0400')
    return struct.pack('<IIH', 7, 1, len(paths)) + 'Dross SD\0'.encode('utf-16le') + paths


def boot_target():
    steamos = struct.pack('<IIH', 7, 1, 4) + 'SteamOS\0'.encode('utf-16le') + bytes.fromhex('7fff0400')
    raw = {key('BootCurrent'): b64(struct.pack('<IH', 6, 0)), key('BootOrder'): b64(struct.pack('<IHH', 7, 0, 0x2001)),
           key('BootD032'): b64(sd_entry()), key('Boot0000'): b64(steamos)}
    return freeze({'raw_base64': raw, 'boot_id': 'steamos-boot'}, 'D032', '0000', '2' * 32)[1]


class Program(unittest.TestCase):
    def test_runs_against_the_idle_variables_and_never_writes_one(self):
        cfg = boot_target()
        for body, writable in ((deck_install.BACKUP, False), (deck_install.REPLACE, True)):
            code = deck_install.program(cfg, body, writable)
            idle = eval(code.split('\n', 1)[0].split('=', 1)[1])
            self.assertNotIn(key('BootD032'), idle)
            self.assertNotIn("assert raw()==cfg['raw_base64']", code)
            for write in ('efibootmgr', 'O_CREAT', "open('/sys/firmware"):
                self.assertNotIn(write, code)
            self.assertIn("EFI_RELATIVE='EFI/DROSS/SD-PRODUCTION.EFI'", code)
            self.assertIn("'rw,nosuid,nodev,noexec'" if writable else "'ro,nosuid,nodev,noexec'", code)
            compile(code, 'remote', 'exec')

    def test_needs_the_lease(self):
        with patch.dict(os.environ, {'GPUQ_TICKET': ''}):
            with self.assertRaisesRegex(RuntimeError, 'lease'):
                deck_install.install(boot_target(), 'h:/x', 'a' * 40, '/nonexistent', 7)


class Replace(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.mount = self.root / 'esp'
        self.mount.mkdir()
        self.image = self.mount / 'DROSS.EFI'
        self.old = b'previous EFI'
        self.image.write_bytes(self.old)
        self.other = self.mount / 'unrelated.EFI'
        self.other.write_bytes(b'preserve')
        self.payload = b'new EFI' * (1 << 18)
        self.digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
        self.calls = []
        self.corrupt_backup = False
        self.free = 1 << 40

    def remote(self, code, out, label, source=None, destination=None):
        self.calls.append(label)
        # The emitted body runs unchanged, with only the card's ESP replaced by the fixture.
        prefix = code[:code.index('INSTALL_RAW=')]
        start = code.index('  image=mount/EFI_RELATIVE')
        end = code.index('\n finally:subprocess.run', start)
        body = textwrap.dedent(code[start:end])
        output = io.BytesIO()
        sys = type('Sys', (), {'stdin': type('In', (), {'buffer': io.BytesIO(self.payload)})(),
                               'stdout': type('Out', (), {'buffer': output})()})()
        statvfs = lambda path: type('S', (), {'f_bavail': self.free, 'f_frsize': 1})()
        osmod = type('Os', (), {'statvfs': staticmethod(statvfs), 'fsync': staticmethod(os.fsync)})()
        env = dict(mount=self.mount, EFI_RELATIVE='DROSS.EFI', digest=self.digest, os=osmod, sys=sys, json=json,
                   shutil=__import__('shutil'))
        exec(prefix, env)
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            exec(body, env)
        if destination:
            destination.write_bytes(b'bad' if self.corrupt_backup else output.getvalue())
            return None
        return json.loads(printed.getvalue())

    def install(self):
        fake_program = lambda cfg, body, writable=False: ('INSTALL_RAW={}\ntry:\n' + ''.join('  ' + line + '\n' for line in body.splitlines())
                                                          + ' finally:subprocess.run([])\n')
        with patch.dict(os.environ, GPUQ_TICKET='1'), \
                patch.object(deck_install.controller_identity, 'inspect', return_value={'controller': 'fixture'}), \
                patch.object(deck_install.boot, 'lease_state', return_value={}), \
                patch.object(deck_install.run_manifest, 'artifact_info',
                             return_value=dict(path='h:/b/DROSS.EFI', size=len(self.payload),
                                               sha256=hashlib.sha256(self.payload).hexdigest())), \
                patch.object(deck_install, 'program', side_effect=fake_program), \
                patch.object(deck_install, 'remote', side_effect=self.remote):
            return deck_install.install(boot_target(), 'h:/b/DROSS.EFI', 'a' * 40, self.root / 'results', 1)

    def test_replacement_keeps_a_checked_copy_and_the_other_files(self):
        config = self.install()
        self.assertEqual(self.image.read_bytes(), self.payload)
        self.assertEqual(self.other.read_bytes(), b'preserve')
        self.assertEqual((self.root / 'results/previous.EFI').read_bytes(), self.old)
        self.assertEqual(self.calls, ['backup', 'install'])
        self.assertEqual(config['installed_efi_sha256'], hashlib.sha256(self.payload).hexdigest())
        self.assertEqual(config['native_source_commit'], 'a' * 40)
        self.assertEqual(json.loads((self.root / 'results/boot-config.json').read_text()), config)

    def test_a_bad_copy_of_the_old_image_writes_nothing(self):
        self.corrupt_backup = True
        with self.assertRaisesRegex(AssertionError, 'previous EFI changed'):
            self.install()
        self.assertEqual(self.image.read_bytes(), self.old)

    def test_a_card_without_an_image_gets_one(self):
        self.image.unlink()
        self.install()
        self.assertEqual(self.image.read_bytes(), self.payload)

    def test_a_bad_new_image_keeps_the_old_one_when_there_is_room(self):
        original = self.remote

        def corrupt(code, *args, **kwargs):
            if 'NEW_SHA=' in code:
                code = code.replace(hashlib.sha256(self.payload).hexdigest(), '0' * 64)
            return original(code, *args, **kwargs)
        with patch.object(self, 'remote', side_effect=corrupt):
            with self.assertRaisesRegex(AssertionError, 'new EFI hash differs'):
                self.install()
        self.assertEqual(self.image.read_bytes(), self.old)
        self.assertEqual(sorted(p.name for p in self.mount.iterdir()), ['DROSS.EFI', 'unrelated.EFI'])

    def test_with_room_for_one_image_the_old_goes_first(self):
        self.free = len(self.payload) + (16 << 20) - 1
        self.install()
        self.assertEqual(self.image.read_bytes(), self.payload)

    def test_too_little_room_writes_nothing(self):
        self.free = 0
        with self.assertRaisesRegex(AssertionError, 'insufficient ESP space'):
            self.install()
        self.assertEqual(self.image.read_bytes(), self.old)


if __name__ == '__main__':
    unittest.main()
