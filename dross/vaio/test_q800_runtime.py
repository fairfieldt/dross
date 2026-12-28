#!/usr/bin/env python3
"""Checks for vaio/q800_runtime.py: pinned runtime source unpacking, size-only disk fixture, ELF bounds."""
import hashlib
import io
import json
import os
from pathlib import Path
import struct
import sys
import tarfile
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import q800_runtime as qr


def minimal_elf(size=128):
    data = bytearray(size)
    data[:6] = b'\x7fELF\x01\x01'
    magic = 0x1BADB002
    data[16:28] = struct.pack('<III', magic, 0, (-magic) & 0xFFFFFFFF)
    return bytes(data)


def fake_runtime_script(log_env='FAKE_RUNTIME_LOG'):
    return f'''#!/usr/bin/env python3
import json, os, struct, sys
from pathlib import Path
args = sys.argv[1:]
out = Path(args[args.index("--out")+1])
size_path = Path(args[args.index("--q800-disk-path")+1]) if "--q800-disk-path" in args else None
record = {{"args": args, "disk_path": str(size_path) if size_path else None,
           "disk_size": size_path.stat().st_size if size_path else None,
           "disk_content_read": False, "jit": os.environ.get("M68K040_JIT")}}
Path(os.environ["{log_env}"]).write_text(json.dumps(record))
data = bytearray(128)
data[:6] = b"\\x7fELF\\x01\\x01"
magic = 0x1BADB002
data[16:28] = struct.pack("<III", magic, 0, (-magic) & 0xFFFFFFFF)
out.write_bytes(data)
'''


class Q800RuntimeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.old_store = os.environ.get('DROSS_INPUT_STORE')
        os.environ['DROSS_INPUT_STORE'] = str(self.root/'store')
        self.kernel = self.root/'kernel.elf'
        self.bundle = self.root/'boot.bundle'
        self.kernel.write_bytes(b'kernel')
        self.bundle.write_bytes(b'bundle')
        self.log = self.root/'runtime-log.json'
        self.old_log = os.environ.get('FAKE_RUNTIME_LOG')
        os.environ['FAKE_RUNTIME_LOG'] = str(self.log)

    def tearDown(self):
        if self.old_store is None:
            os.environ.pop('DROSS_INPUT_STORE', None)
        else:
            os.environ['DROSS_INPUT_STORE'] = self.old_store
        if self.old_log is None:
            os.environ.pop('FAKE_RUNTIME_LOG', None)
        else:
            os.environ['FAKE_RUNTIME_LOG'] = self.old_log
        self.tmp.cleanup()

    def archive(self, body=None, files=None, loader=None):
        archive = self.root/'crusoe-tm5-test.tar.gz'
        body = fake_runtime_script() if body is None else body
        contents = {}
        for name in qr.REQUIRED_RUNTIME_FILES:
            contents[name] = '# pinned source file\n'
        contents['tm5/vaio_warm_loader.c'] = '/* loader */\n' + (qr.WATCHDOG_GUARD + '\n') * 2
        contents['tm5/vaio_quadra_boot.py'] = body
        if loader is not None:
            contents['tm5/vaio_warm_loader.c'] = loader
        if files is not None:
            for name, value in files.items():
                if value is None:
                    contents.pop(name, None)
                else:
                    contents[name] = value
        with tarfile.open(archive, 'w:gz') as tar:
            for name, text in contents.items():
                info = tarfile.TarInfo('crusoe-tm5/'+name)
                raw = text.encode()
                info.size = len(raw)
                info.mode = 0o755
                tar.addfile(info, io.BytesIO(raw))
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        pin = {'archive': archive.name, 'sha256': digest, 'revision': 'a'*40,
               'prefix': 'crusoe-tm5', 'url': None}
        return archive, pin

    def test_default_root_is_the_dross_tree(self):
        self.assertEqual(qr.DROSS, HERE.parent)
        self.assertTrue((qr.DROSS/'platforms.toml').is_file())
        self.assertTrue((qr.DROSS/'tools/pinned.py').is_file())
        self.assertNotEqual(qr.DROSS, HERE.parent.parent)

    def test_declared_pin_has_a_full_source_revision_and_archive_hash(self):
        pin = qr.runtime_pin()
        self.assertRegex(pin['revision'], r'^[0-9a-f]{40}$')
        self.assertRegex(pin['sha256'], r'^[0-9a-f]{64}$')
        self.assertEqual(pin['prefix'], 'crusoe-tm5')
        self.assertTrue(pin['archive'].startswith('crusoe-tm5-'))

    def test_disk_file_must_be_the_exact_separate_quadra_dross_fixture(self):
        self.assertEqual(qr.disk_file_relative('dross/quadra-dross.hda'), 'dross/quadra-dross.hda')
        self.assertEqual(qr.disk_file_relative('DROSS/Quadra-Dross.HDA'), 'dross/quadra-dross.hda')
        for bad in ('dross/quadra.hda', 'dross/../dross/quadra-dross.hda', 'x/quadra-dross.hda',
                    '/tmp/quadra-dross.hda', 'quadra-dross.hda'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                qr.disk_file_relative(bad)

    def test_verify_runtime_elf_rejects_bad_payloads_and_oversize(self):
        qr.verify_runtime_elf(minimal_elf())
        with self.assertRaisesRegex(ValueError, 'Multiboot1'):
            qr.verify_runtime_elf(b'\x7fELF\x01\x01'+bytes(120))
        with self.assertRaisesRegex(ValueError, 'ELF32'):
            qr.verify_runtime_elf(b'not an elf' + bytes(120))
        oversize = b'\x7fELF\x01\x01' + bytes(qr.MAX_UPLOAD)
        with self.assertRaisesRegex(ValueError, '24'):
            qr.verify_runtime_elf(oversize)

    def test_builds_with_the_pinned_source_and_size_only_disk_fixture(self):
        archive, pin = self.archive()
        out = self.root/'out/vaio-q800.elf'
        seen = {}

        def runner(command, **kwargs):
            seen['command'] = command
            seen['env'] = kwargs['env']
            seen['cwd'] = kwargs['cwd']
            import subprocess
            return subprocess.run(command, **kwargs)

        manifest = qr.build_runtime_elf(out=out, kernel=self.kernel, bundle=self.bundle,
                                        archive=archive, wdt_sec=300,
                                        disk_file='dross/quadra-dross.hda',
                                        disk_bytes=256 << 20, dross_source='e'*40,
                                        cache=self.root/'cache', pin=pin, runner=runner,
                                        env=dict(os.environ, M68K040_JIT='0'))
        self.assertTrue(out.is_file())
        self.assertEqual(out.read_bytes(), minimal_elf())
        self.assertEqual(manifest['artifact'], 'vaio-q800.elf')
        self.assertEqual(manifest['dross_source'], 'e'*40)
        self.assertEqual(manifest['runtime_source']['revision'], 'a'*40)
        self.assertEqual(manifest['q800_disk_file'], 'dross/quadra-dross.hda')
        self.assertEqual(manifest['q800_disk_bytes'], 256 << 20)
        self.assertFalse(manifest['q800_disk_content_embedded'])
        self.assertEqual(manifest['watchdog'], 'loader')
        self.assertFalse(manifest['runtime_no_wdt'])
        self.assertEqual((manifest['wdt_sec'], manifest['wdt_regcc']), (300, '0x85'))
        record = json.loads(self.log.read_text())
        self.assertNotIn('--no-wdt', record['args'])
        self.assertEqual(record['args'][record['args'].index('--wdt-sec')+1], '300')
        self.assertEqual(record['args'][record['args'].index('--screen')+1], '640x480')
        self.assertEqual(record['args'][record['args'].index('--q800-disk-file')+1], 'dross/quadra-dross.hda')
        self.assertEqual(record['disk_size'], 256 << 20)
        self.assertFalse(Path(record['disk_path']).exists())   # temporary size fixture only
        # The source tree was unpacked from the cache, not from another checkout; M68K040_JIT is forced on and
        # the builder gets an empty private HOME, never the builder's ~/.local/state or another checkout.
        self.assertTrue(str(seen['cwd']).startswith(str(self.root/'cache')))
        self.assertEqual(seen['env']['M68K040_JIT'], '1')
        self.assertTrue(str(seen['env']['HOME']).startswith(str(self.root/'out')))
        self.assertNotEqual(seen['env']['HOME'], os.environ.get('HOME'))
        self.assertTrue(Path(record['disk_path']).name == 'size-only.hda')

    def test_runtime_source_audit_requires_all_inputs_and_the_no_wdt_guard(self):
        called = []
        def runner(*_args, **_kwargs):
            called.append(True)
        archive, pin = self.archive(files={'tm5/vaio_usb_hid.h': None})
        with self.assertRaisesRegex(ValueError, 'missing required files'):
            qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                 archive=archive, wdt_sec=300, disk_file='dross/quadra-dross.hda',
                                 disk_bytes=4096, cache=self.root/'cache1', pin=pin, runner=runner)
        archive2, pin2 = self.archive(loader='if (RV32_NO_WATCHDOG) {\\n    arm_ali_m7101_watchdog((uint8_t)RV32_WDT_REGCC);\\n}\\n')
        with self.assertRaisesRegex(ValueError, 'watchdog guard'):
            qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                 archive=archive2, wdt_sec=300, disk_file='dross/quadra-dross.hda',
                                 disk_bytes=4096, cache=self.root/'cache2', pin=pin2, runner=runner)
        archive3, pin3 = self.archive(loader=qr.WATCHDOG_GUARD*2+'\\n/* watchdog disarm writes regCC */\\n')
        with self.assertRaisesRegex(ValueError, 'disarm'):
            qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                 archive=archive3, wdt_sec=300, disk_file='dross/quadra-dross.hda',
                                 disk_bytes=4096, cache=self.root/'cache3', pin=pin3, runner=runner)
        self.assertEqual(called, [])

    def test_real_pinned_archive_audit_when_present(self):
        pin = qr.runtime_pin()
        try:
            import pinned
        except ImportError:
            self.skipTest('pinned.py unavailable')
        saved = os.environ.pop('DROSS_INPUT_STORE', None)
        try:
            archive = pinned.stored(pin['sha256'])
        finally:
            if saved is not None:
                os.environ['DROSS_INPUT_STORE'] = saved
        if not archive.is_file():
            self.skipTest('pinned crusoe runtime archive not in the input store')
        tree = qr._source_tree(pin, archive, self.root/'realcache')
        qr.audit_runtime_source(tree)
        self.assertIn('def ensure_vaio_mbr_snapshot', (tree/'tm5/test_m68k_stage2_cms.py').read_text())
        self.assertTrue((tree/'tm5/test_vaio_real_silicon_audit.py').is_file())
        loader = (tree/'tm5/vaio_warm_loader.c').read_text()
        self.assertEqual(loader.count('RV32_NO_WATCHDOG'), 2)
        self.assertIn(qr.WATCHDOG_GUARD, loader)
        # Readback: the wrapper's regCC byte is the pinned runtime builder's own loader value.
        import importlib.util
        sys.path.insert(0, str(tree/'tm5'))
        try:
            spec = importlib.util.spec_from_file_location('pinned_vaio_quadra_boot',
                                                          tree/'tm5/vaio_quadra_boot.py')
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
        finally:
            sys.path.remove(str(tree/'tm5'))
        for seconds in (1, 30, 63, 64, 300, 3780):
            with self.subTest(seconds=seconds):
                self.assertEqual(qr.watchdog_regcc(seconds), module.wdt_regcc_for_seconds(seconds))

    def test_rejects_wrong_pin_and_invalid_fixture_before_running_the_builder(self):
        archive, pin = self.archive()
        called = []
        def runner(*_args, **_kwargs):
            called.append(True)
        bad = dict(pin, sha256='0'*64)
        with self.assertRaisesRegex(ValueError, 'SHA-256'):
            qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                 archive=archive, wdt_sec=300, disk_file='dross/quadra-dross.hda',
                                 disk_bytes=4096, cache=self.root/'cache', pin=bad, runner=runner)
        with self.assertRaisesRegex(ValueError, '4096'):
            qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                 archive=archive, wdt_sec=300, disk_file='dross/quadra-dross.hda',
                                 disk_bytes=100, cache=self.root/'cache', pin=pin, runner=runner)
        with self.assertRaisesRegex(ValueError, 'quadra-dross'):
            qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                 archive=archive, wdt_sec=300, disk_file='dross/quadra.hda',
                                 disk_bytes=4096, cache=self.root/'cache', pin=pin, runner=runner)
        for bad_wdt in (0, -1, 3781):
            with self.subTest(wdt=bad_wdt), self.assertRaisesRegex(ValueError, 'watchdog'):
                qr.build_runtime_elf(out=self.root/'o.elf', kernel=self.kernel, bundle=self.bundle,
                                     archive=archive, wdt_sec=bad_wdt, disk_file='dross/quadra-dross.hda',
                                     disk_bytes=4096, cache=self.root/'cache', pin=pin, runner=runner)
        self.assertEqual(called, [])


if __name__ == '__main__':
    unittest.main()
