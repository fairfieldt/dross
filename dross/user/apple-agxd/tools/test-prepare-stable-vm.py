#!/usr/bin/env python3
"""CPU-only malformed-packet gates; no build or hardware invocation."""
import importlib.util
from pathlib import Path
import struct
import sys
import unittest
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("prepare", Path(__file__).with_name("prepare-stable-vm.py"))
prepare = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prepare)


def executable():
    data = bytearray(144)
    data[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<HH", data, 16, 2, 183)
    struct.pack_into("<QQ", data, 24, 0x1000, 64)
    struct.pack_into("<HH", data, 54, 56, 1)
    struct.pack_into("<IIQQQQQQ", data, 64, 1, 5, 128, 0x1000, 0x1000, 16, 16, 4096)
    return data


class PacketTests(unittest.TestCase):
    def test_static_packet_has_file_backed_executable_entry(self):
        self.assertEqual(prepare.elf(executable())["entry"], 0x1000)
        self.assertEqual(prepare.FRAGMENT, "native apple-agxd @hardware/apple-agx=hardware %mode=client-vm-check\n")

    def test_loader_rejects_wrong_architecture_dynamic_wx_overflow_and_truncation(self):
        changes = [(16, "H", 3), (18, "H", 243), (54, "H", 1), (56, "H", 0),
                   (32, "Q", (1 << 64) - 1), (64, "I", 2), (64, "I", 3), (68, "I", 7),
                   (96, "Q", 17), (104, "Q", 15), (80, "Q", (1 << 64) - 4),
                   (24, "Q", 0), (24, "Q", 0x1010)]
        for offset, fmt, value in changes:
            with self.subTest(offset=offset, value=value):
                data = executable()
                struct.pack_into("<" + fmt, data, offset, value)
                with self.assertRaises(ValueError):
                    prepare.elf(data)
        for end in (0, 63, 119, 143):
            with self.subTest(end=end), self.assertRaises(ValueError):
                prepare.elf(executable()[:end])

    def test_bss_is_not_a_file_backed_entry(self):
        data = executable()
        struct.pack_into("<Q", data, 104, 4096)
        struct.pack_into("<Q", data, 24, 0x1010)
        with self.assertRaises(ValueError):
            prepare.elf(data)


if __name__ == "__main__":
    unittest.main()
