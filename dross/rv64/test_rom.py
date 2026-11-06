import binascii
import unittest
from rom import extract


class RomCaptureTests(unittest.TestCase):
    def fixture(self):
        data = bytes(range(256)) * 2
        crc = binascii.crc32(data) & 0xffffffff
        lines = [f"rv-init: rv-gpu: ROM BEGIN {len(data)} {crc:08x}"]
        lines += [f"rv-init: rv-gpu: ROM {at:06x} {data[at:at+32].hex()}" for at in range(0, len(data), 32)]
        lines += [f"rv-init: rv-gpu: ROM END {crc:08x}"]
        return data, lines

    def test_complete_capture_ignores_other_console_messages(self):
        data, lines = self.fixture()
        lines.insert(3, "kernel: other message")
        self.assertEqual(extract("\r\n".join(lines).encode()), data)

    def test_rejects_partial_duplicate_reordered_and_corrupt_transfers(self):
        _, original = self.fixture()
        cases = [original[:-1], original[1:], original + original,
                 original[:4] + original[5:], original[:4] + original[3:],
                 original[:2] + [original[3], original[2]] + original[4:]]
        corrupt = original.copy()
        corrupt[2] = corrupt[2][:-2] + "ff"
        cases.append(corrupt)
        corrupt = original.copy()
        corrupt[-1] = "rv-init: rv-gpu: ROM END 00000000"
        cases.append(corrupt)
        for lines in cases:
            with self.subTest(lines=lines[:3]):
                with self.assertRaises(ValueError):
                    extract("\n".join(lines).encode())


if __name__ == "__main__":
    unittest.main()
