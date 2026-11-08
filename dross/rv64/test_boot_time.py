"""Host-only checks; no firmware, media or hardware access."""
import unittest
from unittest.mock import patch
import struct
from boot_time import MAX_EPOCH, install_boot_time, readback_matches, with_boot_time
from fdt_entropy import _parse
from test_fdt_entropy import fixture


class Console:
    def __init__(self, epoch, failure=None):
        self.epoch, self.failure, self.commands = epoch, failure, []

    def command(self, command):
        self.commands.append(command)
        if self.failure and self.failure in command:
            return b'libfdt fdt_setprop(): FDT_ERR_NOSPACE\r\n=> '
        if command.startswith('fdt print'):
            return (f'{command}\r\ndross,boot-epoch = <0x{self.epoch >> 32:08x} '
                    f'0x{self.epoch & 0xffffffff:08x}>;\r\n=> ').encode()
        return b'=> '


class BootTimeTests(unittest.TestCase):
    def test_private_tree_gets_current_epoch_without_changing_its_seed(self):
        original = fixture(bytes([0x5a] * 32))
        updated = with_boot_time(original, 1_794_173_700)
        _, reserves, tree, strings, _, seed_span, _ = _parse(updated)
        self.assertEqual(updated[reserves[0]:reserves[1]], bytes(16))
        start = tree[0] + seed_span[0] + 12
        self.assertEqual(updated[start:start + 32], bytes([0x5a] * 32))
        self.assertEqual(original, fixture(bytes([0x5a] * 32)))
        again = with_boot_time(updated, 1_794_173_800)
        self.assertIn(struct.pack('>Q', 1_794_173_800), again)
        self.assertNotIn(struct.pack('>Q', 1_794_173_700), again)
        self.assertEqual(_parse(again)[5] is not None, True)
        self.assertEqual(len(again) - len(updated), len(b'dross,boot-epoch\0'))

    def test_missing_chosen_and_malformed_trees(self):
        self.assertIsNotNone(_parse(with_boot_time(fixture(chosen=False), 1))[4])
        original = fixture()
        for length in range(len(original)):
            with self.assertRaises(ValueError):
                with_boot_time(original[:length], 1)

    def test_current_host_time_is_installed_as_two_cells_and_read_back(self):
        console = Console(1_794_173_700)
        with patch('boot_time.time.time_ns', return_value=1_794_173_700_123_456_789):
            self.assertEqual(install_boot_time(console, 0x88000000), console.epoch)
        self.assertEqual(console.commands[:2], ['fdt addr 0x88000000', 'fdt resize 0x40'])
        self.assertEqual(len(console.commands), 4)
        self.assertTrue(console.commands[2].startswith('fdt set /chosen dross,boot-epoch <'))
        self.assertFalse(any('saveenv' in c or 'setenv' in c for c in console.commands))

    def test_high_cell_and_bad_readbacks(self):
        epoch = (1 << 32) + 123
        self.assertEqual(install_boot_time(Console(epoch), 0x88000000, epoch=epoch), epoch)
        with self.assertRaises(RuntimeError):
            install_boot_time(Console(epoch - 1), 0x88000000, epoch=epoch)
        for reply in [b'dross,boot-epoch = <0x0>;', b'dross,boot-epoch = <0x0 0x1 0x2>;',
                      b'dross,boot-epoch = <0x0 0x1>;\ndross,boot-epoch = <0x0 0x1>;']:
            self.assertFalse(readback_matches(reply, 1))

    def test_actual_unmatched_property_print_without_semicolon(self):
        # results/rv64-five-tools-deploy-20261108/final-4f8dc749/live-73/uart.log
        reply = (b'=> fdt print /chosen dross,boot-epoch\r\n'
                 b'dross,boot-epoch = <0x00000000 0x6af0ec68>\r\n=> ')
        epoch = 0x6af0ec68
        self.assertTrue(readback_matches(reply, epoch))
        self.assertFalse(readback_matches(reply, epoch + 1))
        self.assertFalse(readback_matches(reply + b'\r\ndross,boot-epoch = <0x0 0x6af0ec68>', epoch))
        self.assertFalse(readback_matches(b'error: dross,boot-epoch = <0x0 0x6af0ec68>', epoch))
        self.assertTrue(readback_matches(b'dross,boot-epoch = <0x0 0x6af0ec68>;', epoch))

    def test_bad_epoch_or_command_never_reaches_handoff(self):
        for epoch in [0, -1, True, 1.5, MAX_EPOCH + 1]:
            console = Console(1)
            with self.assertRaises(ValueError):
                install_boot_time(console, 0x88000000, epoch=epoch)
            self.assertEqual(console.commands, [])
        for failure in ['fdt addr', 'fdt resize', 'fdt set']:
            console = Console(1, failure)
            with self.assertRaises(RuntimeError):
                install_boot_time(console, 0x88000000, epoch=1)
            self.assertFalse(any(c.startswith('fdt print') for c in console.commands))


if __name__ == '__main__':
    unittest.main()
