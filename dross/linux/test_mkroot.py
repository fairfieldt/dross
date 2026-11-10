"""The batched archive loader preserves distinct members, metadata, links and source overlays."""
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
import mkroot


class RootImageTests(unittest.TestCase):
    def test_archives_across_batches_and_overlay(self):
        with tempfile.TemporaryDirectory() as temporary:
            out = Path(temporary)
            archive = out / 'first.tar'
            expected = {f'files/f{i:04}': f'distinct member {i}\n'.encode() for i in range(1030)}
            expected['files/overlay'] = b'first'
            with tarfile.open(archive, 'w') as tar:
                for name, data in expected.items():
                    entry = tarfile.TarInfo(name); entry.size = len(data); entry.mode = 0o640
                    tar.addfile(entry, io.BytesIO(data))
                link = tarfile.TarInfo('files/hard'); link.type = tarfile.LNKTYPE; link.linkname = 'files/f0000'
                tar.addfile(link)
                link = tarfile.TarInfo('files/sym'); link.type = tarfile.SYMTYPE; link.linkname = 'f0001'
                tar.addfile(link)
            overlay = out / 'second.tar'
            expected['files/overlay'] = b'replacement'
            with tarfile.open(overlay, 'w') as tar:
                entry = tarfile.TarInfo('files/overlay'); entry.size = len(expected['files/overlay']); entry.mode = 0o640
                tar.addfile(entry, io.BytesIO(expected['files/overlay']))
            image = out / 'root.img'
            subprocess.run([sys.executable, str(Path(mkroot.__file__)), str(image), '32', str(archive), str(overlay)],
                           check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            dumped = out / 'dumped'; dumped.mkdir()
            subprocess.run([str(mkroot.sbin / 'debugfs'), '-R', f'rdump /files {dumped}', str(image)],
                           check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            for name, data in expected.items():
                self.assertEqual((dumped / name).read_bytes(), data, name)
            self.assertEqual((dumped / 'files/hard').read_bytes(), expected['files/f0000'])
            self.assertEqual(os.readlink(dumped / 'files/sym'), 'f0001')
            def stat(name):
                return subprocess.check_output([str(mkroot.sbin / 'debugfs'), '-R', f'stat /files/{name}', str(image)],
                                               stderr=subprocess.DEVNULL, text=True)
            self.assertEqual(re.search(r'Inode: (\d+)', stat('hard'))[1], re.search(r'Inode: (\d+)', stat('f0000'))[1])
            self.assertIn('Mode:  0640', stat('f0000'))
            self.assertRegex(stat('f0000'), r'User:\s+0\s+Group:\s+0')


if __name__ == '__main__':
    unittest.main()
