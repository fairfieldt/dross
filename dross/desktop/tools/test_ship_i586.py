#!/usr/bin/env python3
"""Live i586 shipping, against small real linked ELF32s and an ordinary local programs folder. No device or VM."""
import contextlib
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import ship
import toolkit


def pair(folder, marker):
    folder.mkdir()
    code = folder / 'code'
    code.write_bytes(b'\x90' * marker + b'\xc3')  # nop; ret
    obj = folder / 'code.o'
    toolkit.run([toolkit.tool('llvm-objcopy'), '-I', 'binary', '-O', 'elf32-i386', '--rename-section',
                 '.data=.text,alloc,load,readonly,code,contents', code, obj])
    script, note = folder / 'kit.ld', folder / 'id.o'
    toolkit.toolkit_script(script)
    kit = folder / 'oscar-toolkit'
    toolkit.note_object(note, 'i586', toolkit.TOOLKIT_ID_NOTE, bytes(16))
    toolkit.lld(['-m', 'elf_i386', '--entry=0', '-T', script, '-o', kit, obj, note])
    identity = toolkit.loadable_digest(kit)
    toolkit.set_id(kit, identity)
    toolkit.note_object(note, 'i586', toolkit.TOOLKIT_NOTE, identity)
    app = folder / 'oscar-camera-view'
    toolkit.lld(['-m', 'elf_i386', '--entry=0', '-T', ship.dross / 'user/user.ld', '-o', app, obj, note])
    return app, kit, identity


class LiveShip(unittest.TestCase):
    def test_service_really_ran_the_new_image(self):
        listing = "  3  service   170  running    2      0  btd (shipped)\n  4  service  201  running  3  0  mb86393d\n"
        with patch.object(ship, 'remote', return_value=subprocess.CompletedProcess([], 0, listing)):
            self.assertEqual(ship.service_starts('fixture', 'btd', 'i586'), [(2, True)])
            self.assertEqual(ship.service_starts('fixture', 'mb86393d', 'i586'), [(3, False)])
            self.assertEqual(ship.service_starts('fixture', 'td', 'i586'), [])

    def test_restart_acknowledged_still_needs_new_shipped_run(self):
        with (
            tempfile.NamedTemporaryFile() as f,
            patch.object(ship, 'i586_payload', return_value=(bytes.fromhex('7f454c46'),)),
            patch.object(ship, 'remote', side_effect=[subprocess.CompletedProcess([], 0, 'i586'),
                                                      subprocess.CompletedProcess([], 0, 'done')]),
            patch.object(ship, 'put', return_value=True), patch.object(ship.time, 'sleep'),
            patch.object(ship, 'service_starts', side_effect=[[(1, False)], [(2, False)], [(3, True)]]) as starts,
        ):
            ship.restart_service('fixture', 'mb86393d', Path(f.name))
        self.assertEqual(starts.call_count, 3)

    def test_override_and_toolkit_survive_rollback(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app_a, _, id_a = pair(root / 'a', 3)
            app_b, kit_b, id_b = pair(root / 'b', 4)
            self.assertNotEqual(id_a, id_b)
            # The image's immutable list and store stand for the resident install's programs. No ship or rollback
            # is allowed to address either: all writes, including the companion toolkits, go to bin/VERSION.
            oscar = root / 'oscar'
            for rel in ['images/A/programs', 'images/B/programs', 'store/immutable']:
                p = oscar / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(rel)
            versioned = oscar / 'bin' / ship.protocol_version()

            def local(host, cmd, **kwargs):
                if cmd.startswith('uname -'):
                    return subprocess.CompletedProcess([], 0, 'dross\n' if '-r' in cmd else 'i586\n')
                if cmd.startswith('cat /etc/dross-platform'):
                    return subprocess.CompletedProcess([], 0, '{"platform":"vaio-vm"}')
                if 'test -x /usr/bin/close' in cmd:
                    return subprocess.CompletedProcess([], 0, '')
                # Handle both absolute guest paths and the absolute tmp paths `readlink` returns for later use.
                cmd = cmd.replace(' /oscar/', f' {oscar}/').replace('&& sync', '&& true')
                return subprocess.run(['sh', '-ce', cmd], **kwargs)

            def call(*args):
                with patch.object(sys, 'argv', ['ship.py', '--host', 'fixture', *args]), \
                     patch.object(ship, 'remote', local), contextlib.redirect_stdout(io.StringIO()):
                    ship.main()

            def notes(path, kind):
                return [v for k, v in toolkit.program_notes(path) if k == kind]

            try:
                with self.assertRaisesRegex(SystemExit, 'image-owned disk apps'):
                    call('--missing')
                name = app_a.name
                path = versioned / name
                call(name, '--file', str(app_a))
                a_source = (versioned / f'{name}.source').read_bytes()
                self.assertEqual(notes(path, 2), [id_a])
                call(name, '--file', str(app_b))
                self.assertEqual(notes(path, 2), [id_b])
                for identity in (id_a, id_b):
                    saved = versioned / f'oscar-toolkit.{identity.hex()}'
                    self.assertEqual(notes(saved, 3), [identity])
                    self.assertEqual(toolkit.loadable_digest(saved, zero_id=identity), identity)
                call(name, '--rollback')
                self.assertEqual(notes(path, 2), [id_a])
                self.assertEqual((versioned / f'{name}.source').read_bytes(), a_source)
                # Swapping in an unmatched provider must not disturb the current override.
                kit_b.write_bytes(app_a.with_name('oscar-toolkit').read_bytes())
                with self.assertRaisesRegex(SystemExit, 'does not match'):
                    call(name, '--file', str(app_b))
                self.assertEqual(notes(path, 2), [id_a])
                with self.assertRaisesRegex(SystemExit, 'self-contained'):
                    call('--restart', 'mb86393d', '--file', str(app_a))
                call(name, '--remove')
                self.assertFalse(path.exists())
                for rel in ['images/A/programs', 'images/B/programs', 'store/immutable']:
                    self.assertEqual((oscar / rel).read_text(), rel)
            finally:
                ship.use_architecture('x86_64')


if __name__ == '__main__':
    unittest.main()
