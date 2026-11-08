"""Inert source-carrier controls: exact content, traversal and existing-file protection."""
import hashlib
import io
from pathlib import Path
import tarfile
import tempfile
import unittest

from rust_src_install import extract_sources, verify


class SourceTests(unittest.TestCase):
    def carrier(self, root, entries):
        path = root / 'source.tar.gz'
        with tarfile.open(path, 'w:gz') as archive:
            for name, content in entries:
                member = tarfile.TarInfo(name)
                member.size = len(content)
                archive.addfile(member, io.BytesIO(content))
        return path

    def spec(self, entries):
        return {name: {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()} for name, data in entries}

    def test_stream_and_full_readback(self):
        entries = [('lib/a/one.rs', b'first'), ('lib/a/two.rs', b'second'), ('lib/b/three.rs', b'third')]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stage = root / 'stage'
            stage.mkdir(mode=0o700)
            files = self.spec(entries)
            extract_sources(self.carrier(root, entries), stage, files)
            verify(stage, {'files': files})
            self.assertEqual((stage / entries[-1][0]).read_bytes(), entries[-1][1])

    def test_inventory_size_checksum_and_duplicate_rejected(self):
        good = [('lib/a.rs', b'correct')]
        variants = [([], self.spec(good)), (good * 2, self.spec(good)),
                    ([('lib/a.rs', b'bad')], self.spec(good)),
                    ([('lib/a.rs', b'wrong!!')], self.spec(good))]
        for entries, files in variants:
            with self.subTest(entries=entries), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                stage = root / 'stage'
                stage.mkdir(mode=0o700)
                with self.assertRaises(ValueError):
                    extract_sources(self.carrier(root, entries), stage, files)

    def test_traversal_and_symlink_components_do_not_write_outside(self):
        for name in ['../outside/new', '/absolute/new', 'lib//new']:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                stage = root / 'stage'
                stage.mkdir(mode=0o700)
                entries = [(name, b'bad')]
                with self.assertRaises(ValueError):
                    extract_sources(self.carrier(root, entries), stage, self.spec(entries))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stage = root / 'stage'
            stage.mkdir(mode=0o700)
            outside = root / 'outside'
            outside.mkdir()
            (outside / 'keep').write_bytes(b'unchanged')
            (stage / 'lib').symlink_to(outside, target_is_directory=True)
            entries = [('lib/keep', b'bad')]
            with self.assertRaises(OSError):
                extract_sources(self.carrier(root, entries), stage, self.spec(entries))
            self.assertEqual((outside / 'keep').read_bytes(), b'unchanged')

    def test_exclusive_final_file_and_private_stage(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stage = root / 'stage'
            stage.mkdir(mode=0o700)
            (stage / 'keep').write_bytes(b'unchanged')
            entries = [('keep', b'bad')]
            archive = self.carrier(root, entries)
            with self.assertRaises(FileExistsError):
                extract_sources(archive, stage, self.spec(entries))
            self.assertEqual((stage / 'keep').read_bytes(), b'unchanged')
            stage.chmod(0o755)
            with self.assertRaisesRegex(ValueError, 'not private'):
                extract_sources(archive, stage, self.spec(entries))


if __name__ == '__main__':
    unittest.main()
