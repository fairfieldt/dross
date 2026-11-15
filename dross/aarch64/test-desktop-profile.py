#!/usr/bin/env python3
"""Service/configuration gates; no compiler, filesystem image or QEMU."""
import ast
import hashlib
import io
import tarfile
import fetch_git
import json
from pathlib import Path
import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from desktop_profile import geometry, phone_configuration, display_arguments

HERE = Path(__file__).resolve().parent


def full_configuration():
    tree = ast.parse((HERE / 'build-desktop.py').read_text())
    main = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == 'main')
    value = next(node.value for node in main.body if isinstance(node, ast.Assign)
                 and any(isinstance(t, ast.Name) and t.id == 'conf' for t in node.targets))
    return eval(compile(ast.Expression(value), '<full desktop configuration>', 'eval'),
                {'grants': '@module/oscar-python=module/oscar-python @module/oscar-six=module/oscar-six',
                 'font_args': '@font=file/font', 'args': SimpleNamespace(source_sha='a' * 40, browser=None), 'browser': ''})


class ProfileTests(unittest.TestCase):
    def test_portrait_and_landscape_native_scanout_and_single_scale(self):
        for orientation, expected in [('portrait', (1080, 2340, 360, 780)),
                                      ('landscape', (2340, 1080, 780, 360))]:
            g = geometry(orientation)
            self.assertEqual(tuple(g[k] for k in ['width', 'height', 'logical_width', 'logical_height']), expected)
            config = phone_configuration(full_configuration(), g)
            self.assertEqual(config.count('%scale=3'), 1)
            self.assertEqual(config.count('@keyboard=client/keyboard'), 1)
            self.assertIn(f"%width={g['logical_width']} %screen-height={g['logical_height']}", config)
            self.assertIn('virtio-multitouch-device', display_arguments(g))
            self.assertIn(f"dross.display={g['width']}x{g['height']}", display_arguments(g))

    def test_real_services_and_grants_survive_touch_integration(self):
        original = full_configuration()
        config = phone_configuration(original, geometry('portrait'))
        for line in original.splitlines():
            if line.startswith(('native oscar-session ', 'native oscar-launcher ', 'native fsd ', 'service fsd ')): continue
            self.assertIn(line + '\n', config)
        for token in ['require fsready 60000 7265616479', 'mount root /disk',
                      '@module/oscar-python=module/oscar-python', '@module/oscar-six=module/oscar-six',
                      '%files-root=/home', '%source-root=/home/src', '%source-path=/disk/home/src',
                      '@module/en-words.txt=grant/oscar-scrawl/file/en-words.txt',
                      '@module/webb3-ca=grant/oscar-webb3/ca', '%epoch=$boot-epoch',
                      '/disk/.tailscale', '%mobile=1', '%start=notepad', '%cutout=150x96', '%touch=1']:
            self.assertIn(token, config)
        self.assertNotIn('%cutout', phone_configuration(original, geometry('landscape')))

    def test_invalid_or_duplicate_keyboard_bootstrap_is_rejected(self):
        with self.assertRaises(ValueError): geometry('invalid')
        for config in ['', full_configuration() + '\nnative oscar-session duplicate',
                       phone_configuration(full_configuration(), geometry('portrait'))]:
            with self.assertRaises(ValueError): phone_configuration(config, geometry('portrait'))

    def test_runner_uses_persistent_disk_hvf_multitouch_and_new_evidence(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary).resolve()
            hashes = {}
            for name in ['kernel.Image', 'desktop.bundle']:
                data = name.encode(); (directory / name).write_bytes(data)
                hashes[name] = {'sha256': hashlib.sha256(data).hexdigest()}
            disk = directory / 'data.img'; disk.write_bytes(b'mutable byte fixture')
            (directory / 'manifest.json').write_text(json.dumps({'source_sha': 'a' * 40,
                'profile': '6t', 'geometry': geometry('portrait'), 'files': hashes}))
            with patch('sys.argv', ['run-desktop.py', str(directory)]), patch('platform.machine', return_value='arm64'), patch('platform.system', return_value='Darwin'), patch('shutil.which', return_value='/qemu'), patch('shutil.disk_usage', return_value=SimpleNamespace(free=100 << 30)), patch('subprocess.run', return_value=SimpleNamespace(returncode=0)) as run, patch('builtins.print'):
                with self.assertRaises(SystemExit) as exit: runpy.run_path(str(HERE / 'run-desktop.py'), run_name='__main__')
            self.assertEqual(exit.exception.code, 0)
            command = run.call_args.args[0]
            self.assertEqual(command[command.index('-accel') + 1], 'hvf')
            self.assertIn('virtio-multitouch-device', command)
            self.assertIn(f'if=none,id=disk,format=raw,file={disk}', command)
            self.assertFalse(any('snapshot' in arg for arg in command))
            self.assertEqual(disk.read_bytes(), b'mutable byte fixture')
            evidence = list(directory.glob('run-*/run.json'))
            self.assertEqual(len(evidence), 1)
            self.assertEqual(json.loads(evidence[0].read_text())['source_sha'], 'a' * 40)


class GitClosureTests(unittest.TestCase):
    def test_foreign_elf_is_rejected(self):
        for machine in [62, 243]:
            header = bytearray(64); header[:6] = b'\x7fELF\x02\x01'; header[18:20] = machine.to_bytes(2, 'little')
            with self.assertRaisesRegex(ValueError, 'AArch64'): fetch_git.regular_record(header, 'foreign')

    def test_pinned_package_is_audited_without_executing_or_extracting(self):
        with tempfile.TemporaryDirectory() as temporary:
            out = Path(temporary); archive = out / 'git-fixture.apk'
            header = bytearray(64); header[:6] = b'\x7fELF\x02\x01'; header[18:20] = (183).to_bytes(2, 'little')
            with tarfile.open(archive, 'w:gz') as packed:
                member = tarfile.TarInfo('usr/bin/git'); member.size = len(header)
                packed.addfile(member, io.BytesIO(header))
            raw = archive.read_bytes(); lock = out / 'lock.json'
            lock.write_text(json.dumps({'git': {'version': 'fixture', 'bytes': len(raw),
                                              'sha256': hashlib.sha256(raw).hexdigest()}}))
            with patch.object(fetch_git, 'LOCK', lock), patch('urllib.request.urlopen') as network:
                target, manifest = fetch_git.fetch(out)
                network.assert_not_called()
                self.assertEqual(manifest['files']['usr/bin/git']['elf_machine'], 183)
                self.assertFalse((out / 'usr').exists())
                with tarfile.open(target) as packed: self.assertEqual(packed.extractfile('usr/bin/git').read(), header)
                archive.write_bytes(raw + b'changed')
                with self.assertRaisesRegex(ValueError, 'checksum/size'): fetch_git.fetch(out)


if __name__ == '__main__': unittest.main()
