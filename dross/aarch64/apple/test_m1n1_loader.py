import types
import unittest

import m1n1_loader


class ImageReservation(unittest.TestCase):
    def reservation(self, length, declared, compression='none', magic=b'ARM\x64'):
        payload = bytearray(length)
        payload[16:24] = declared.to_bytes(8, 'little')
        payload[56:60] = magic
        state = {'payload': payload, 'args': types.SimpleNamespace(compression=compression)}
        exec(m1n1_loader.patch_sources({m1n1_loader.PATH: m1n1_loader.ORIGINAL})[m1n1_loader.PATH], state)
        return state['kernel_size']

    def test_bss_and_alignment_footprint(self):
        self.assertEqual(self.reservation(2120976, 4554752), 4554752)

    def test_file_cannot_exceed_reservation(self):
        self.assertEqual(self.reservation(4096, 1024), 4096)

    def test_legacy_and_compressed_keep_decompression_space(self):
        for compression, declared, magic in [('gz', 8192, b'ARM\x64'), ('xz', 8192, b'ARM\x64'),
                                              ('none', 0, b'ARM\x64'), ('none', 8192, b'PE\0\0')]:
            with self.subTest(compression=compression, declared=declared, magic=magic):
                self.assertEqual(self.reservation(4096, declared, compression, magic), 512 << 20)

    def test_changed_pinned_source_is_rejected(self):
        with self.assertRaises(ValueError):
            m1n1_loader.patch_sources({m1n1_loader.PATH: 'kernel_size = 0\n'})


if __name__ == '__main__':
    unittest.main()
