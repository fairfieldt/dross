import importlib.util
from pathlib import Path
import struct
import unittest

spec=importlib.util.spec_from_file_location('hardware_image',Path(__file__).with_name('build-image.py'))
image=importlib.util.module_from_spec(spec);spec.loader.exec_module(image)

class BundleTests(unittest.TestCase):
    def fixture(self):
        data=b'DROSSBND'
        for name in ['dross.elf','init','pcid','unixd','rootfs.tar','ethd','unix-netd']:
            encoded=name.encode();data+=struct.pack('<H',len(encoded))+encoded+struct.pack('<Q',3)+b'abc'
        return data+b'\0\0'
    def test_finds_complete_bundle_after_false_magic(self):
        self.assertEqual(image.bundle(b'header DROSSBND\0\0 junk'+self.fixture())['pcid'],b'abc')
    def test_rejects_truncated_bundle(self):
        with self.assertRaises(ValueError):image.bundle(self.fixture()[:-3])
    def test_rejects_empty_bundle(self):
        with self.assertRaises(ValueError):image.bundle(b'DROSSBND\0\0')

if __name__=='__main__':unittest.main()
