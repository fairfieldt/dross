#!/usr/bin/env python3
"""Host tests for private DTB validation/injection; fixtures are not entropy."""
import struct
import unittest
from fdt_entropy import InvalidDTB, _parse, with_seed


def fixture(seed=None, chosen=True):
    tree = bytearray(struct.pack('>I', 1) + bytes(4))
    if chosen:
        tree.extend(struct.pack('>I', 1) + b'chosen\0\0')
        if seed is not None:
            tree.extend(struct.pack('>III', 3, len(seed), 0) + seed)
            tree.extend(bytes(-len(tree) % 4))
        tree.extend(struct.pack('>I', 2))
    tree.extend(struct.pack('>II', 2, 9))
    strings = b'rng-seed\0'
    header = struct.pack('>10I', 0xd00dfeed, 56 + len(tree) + len(strings), 56,
                         56 + len(tree), 40, 17, 16, 0, len(strings), len(tree))
    return bytearray(header + bytes(16) + tree + strings)


class FdtEntropyTests(unittest.TestCase):
    def test_injects_one_seed_and_preserves_other_blocks(self):
        original = fixture()
        updated = with_seed(original, bytearray([0x5a] * 32))
        _, reserves, tree, strings, _, span, _ = _parse(updated)
        self.assertEqual(updated[reserves[0]:reserves[1]], bytes(16))
        start = tree[0] + span[0] + 12
        self.assertEqual(updated[start:start + 32], bytes([0x5a] * 32))
        self.assertEqual(updated.count(bytes([0x5a] * 32)), 1)
        self.assertEqual(original, fixture())

    def test_replaces_existing_seed_and_creates_chosen_if_missing(self):
        for original in (fixture(bytes([0x6b] * 64)), fixture(chosen=False)):
            updated = with_seed(original, bytes([0x5a] * 32))
            self.assertIsNotNone(_parse(updated)[5])
            self.assertNotIn(bytes([0x6b] * 32), updated)
            self.assertEqual(updated.count(bytes([0x5a] * 32)), 1)

    def test_rejects_truncated_malformed_and_duplicate_fdt(self):
        original = fixture(bytes([0x5a] * 32))
        for n in range(len(original)):
            with self.assertRaises(InvalidDTB):
                with_seed(original[:n], bytes([0x5a] * 32))
        for offset, value in ((0, 0), (8, 0xffffffff), (12, 0xffffffff), (80, 0xffffffff)):
            bad = original.copy()
            struct.pack_into('>I', bad, offset, value)
            with self.assertRaises(InvalidDTB):
                with_seed(bad, bytes([0x5a] * 32))
        # Add a duplicate property while keeping all block sizes consistent.
        bad = original.copy()
        prop = bad[76:120]
        bad[120:120] = prop
        for at in (4, 12, 36):
            struct.pack_into('>I', bad, at, struct.unpack_from('>I', bad, at)[0] + len(prop))
        with self.assertRaises(InvalidDTB):
            with_seed(bad, bytes([0x5a] * 32))

    def test_rejects_missing_short_long_and_zero_entropy(self):
        for seed in (b'', bytes(31), bytes(32), bytes([0x5a] * 33)):
            with self.assertRaises(InvalidDTB):
                with_seed(fixture(), seed)


if __name__ == '__main__':
    unittest.main()
