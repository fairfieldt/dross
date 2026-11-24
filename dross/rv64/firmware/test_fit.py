#!/usr/bin/env python3
"""Checks for fit.py and firmware.py's FIT edit: python3 rv64/firmware/test_fit.py."""
import struct
import unittest
import zlib

import fit


def node(name, props=(), children=()):
    n = fit.Node(name)
    n.props = list(props)
    n.children = list(children)
    return n


def sample(external):
    """A FIT shaped like the Unmatched's u-boot.itb: U-Boot, OpenSBI and a tree, with hashes."""
    datas = {'uboot': b'U' * 1000, 'opensbi': b'O' * 333, 'fdt_1': b'D' * 77}
    images = []
    offset = 0
    for name, kind in (('uboot', b'standalone\0'), ('opensbi', b'firmware\0'), ('fdt_1', b'flat_dt\0')):
        data = datas[name]
        props = [('type', kind)]
        if external:
            props += [('data-size', struct.pack('>I', len(data))), ('data-offset', struct.pack('>I', offset))]
            offset += fit.align(len(data))
        else:
            props += [('data', data)]
        hashes = [node('hash-1', [('algo', b'crc32\0'), ('value', struct.pack('>I', zlib.crc32(data)))])]
        images.append(node(name, props, hashes))
    root = node('', [('description', b'test\0')], [node('images', [], images)])
    tree = fit.serialize({'version': 17, 'last_comp': 16, 'boot_cpu': 0}, root)
    if not external:
        return tree, datas
    blob = tree + b'\0' * (fit.align(len(tree)) - len(tree))
    for name in ('uboot', 'opensbi', 'fdt_1'):
        blob += datas[name] + b'\0' * (fit.align(len(datas[name])) - len(datas[name]))
    return blob, datas


class Fit(unittest.TestCase):
    def test_round_trip_is_byte_exact(self):
        for external in (False, True):
            blob, _ = sample(external)
            self.assertEqual(fit.roundtrip(blob), blob)

    def test_replace_keeps_the_other_images_and_updates_hashes(self):
        for external in (False, True):
            with self.subTest(external=external):
                blob, datas = sample(external)
                new = fit.replace_image(blob, 'opensbi', b'N' * 4097)
                _, root, _, _ = fit.parse(new)
                images = root.child('images')
                self.assertEqual(fit.image_data(new, images.child('opensbi')), b'N' * 4097)
                for name in ('uboot', 'fdt_1'):
                    self.assertEqual(fit.image_data(new, images.child(name)), datas[name])
                value = images.child('opensbi').child('hash-1').get('value')
                self.assertEqual(value, struct.pack('>I', zlib.crc32(b'N' * 4097)))

    def test_unknown_image_is_refused(self):
        blob, _ = sample(True)
        with self.assertRaises(KeyError):
            fit.replace_image(blob, 'kernel', b'x')


if __name__ == '__main__':
    unittest.main()
