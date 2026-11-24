"""Exercise source authentication and cache corruption with a small archive."""
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import prepare


class SourcePreparation(unittest.TestCase):
    def test_extract_verify_and_reject_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            archive = root / 'source.tar.gz'
            with tarfile.open(archive, 'w:gz') as packed:
                item = tarfile.TarInfo('ladybird-test/source.cpp')
                data = b'int main() {}\n'
                item.size = len(data)
                packed.addfile(item, io.BytesIO(data))
            pin = {'revision': 'test', 'archive_sha256': prepare.digest(archive)}
            output = root / 'source'
            with patch.object(prepare, 'PIN', pin):
                self.assertEqual(prepare.prepare(output, archive), output)
                self.assertEqual(prepare.prepare(output, archive), output)
                (output / 'extra.cpp').write_text('unexpected')
                with self.assertRaisesRegex(ValueError, 'Unexpected files'):
                    prepare.prepare(output, archive)
                (output / 'extra.cpp').unlink()
                (output / 'source.cpp').write_text('modified')
                with self.assertRaisesRegex(ValueError, 'Changed source'):
                    prepare.prepare(output, archive)
                archive.write_bytes(b'wrong archive')
                with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
                    prepare.prepare(root / 'another', archive)

    def test_reject_escaping_archive(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            archive = root / 'source.tar.gz'
            with tarfile.open(archive, 'w:gz') as packed:
                item = tarfile.TarInfo('ladybird-test/../../escape')
                packed.addfile(item, io.BytesIO(b''))
            pin = {'revision': 'test', 'archive_sha256': prepare.digest(archive)}
            with patch.object(prepare, 'PIN', pin):
                with self.assertRaisesRegex(ValueError, 'Unsafe archive path'):
                    prepare.prepare(root / 'source', archive)


if __name__ == '__main__':
    unittest.main()
