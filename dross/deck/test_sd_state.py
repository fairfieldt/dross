#!/usr/bin/env python3
"""Owned-namespace archive boundaries and immutable runtime path changes."""
import importlib.util
import io
from pathlib import Path
import tarfile
import unittest

spec = importlib.util.spec_from_file_location('sd_state', Path(__file__).with_name('sd-state.py'))
state = importlib.util.module_from_spec(spec)
spec.loader.exec_module(state)


def member(name, kind=tarfile.REGTYPE, target=''):
    info = tarfile.TarInfo(name)
    info.type, info.linkname = kind, target
    return info


class StateTests(unittest.TestCase):
    def root(self):
        return member(state.NAMESPACE, tarfile.DIRTYPE)

    def test_absolute_guest_link_is_preserved_without_traversal(self):
        items = [self.root(), member(state.NAMESPACE + '/link', tarfile.SYMTYPE, '/data/' + state.NAMESPACE + '/src')]
        self.assertEqual(len(state.paths(items)), 2)

    def test_parent_escape_absolute_and_other_namespace_are_rejected(self):
        for name in ['../outside', '/outside', 'other/home/file', state.NAMESPACE + '/../outside']:
            with self.assertRaises(ValueError):
                state.paths([self.root(), member(name)])

    def test_archive_cannot_write_through_link(self):
        with self.assertRaises(ValueError):
            state.paths([self.root(), member(state.NAMESPACE + '/link', tarfile.SYMTYPE, '/tmp/outside'),
                         member(state.NAMESPACE + '/link/file')])

    def test_hard_links_stay_inside_and_refer_to_files(self):
        entries = [self.root(), member(state.NAMESPACE + '/file'),
                   member(state.NAMESPACE + '/copy', tarfile.LNKTYPE, state.NAMESPACE + '/file')]
        self.assertEqual(len(state.paths(entries)), 3)
        for target in ['../outside', '/outside', state.NAMESPACE + '/missing', state.NAMESPACE]:
            with self.assertRaises(ValueError):
                state.paths([self.root(), member(state.NAMESPACE + '/copy', tarfile.LNKTYPE, target)])

    def test_runtime_only_rebases_known_configs_and_disk_links(self):
        source = io.BytesIO()
        with tarfile.open(fileobj=source, mode='w') as archive:
            for name, data in [('etc/gitconfig', b'[safe]\n directory = /data/src\n'),
                               ('etc/ld-musl-x86_64.path', b'/lib\n/data/tools/lib\n'),
                               ('etc/tailscale.sh', b'state=/data/var/lib/tailscale\n'),
                               ('root/.ssh/authorized_keys', b'public fixture'),
                               ('usr/share/user-note', b'preserve /data/src verbatim')]:
                info = member(name)
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
            archive.addfile(member('usr/local/bin/cc', tarfile.SYMTYPE, '/data/tools/wrappers/cc'))
        output, changed = state.rebase_root(source.getvalue())
        with tarfile.open(fileobj=io.BytesIO(output)) as archive:
            self.assertEqual(archive.extractfile('root/.ssh/authorized_keys').read(), b'public fixture')
            self.assertEqual(archive.extractfile('usr/share/user-note').read(), b'preserve /data/src verbatim')
            self.assertIn(state.PREFIX.encode(), archive.extractfile('etc/gitconfig').read())
            self.assertEqual(archive.getmember('usr/local/bin/cc').linkname, state.PREFIX + '/tools/wrappers/cc')
        self.assertEqual(set(changed), {'etc/gitconfig', 'etc/ld-musl-x86_64.path', 'etc/tailscale.sh', 'usr/local/bin/cc'})


if __name__ == '__main__':
    unittest.main()
