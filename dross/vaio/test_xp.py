#!/usr/bin/env python3
"""xp.py's boot.ini edits, which must leave every byte of XP's file but Dross's one line as it was."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import xp  # noqa: E402

# As XP Professional writes it on a one-partition disk.
XP = ('[boot loader]\r\ntimeout=30\r\ndefault=multi(0)disk(0)rdisk(0)partition(1)\\WINDOWS\r\n'
      '[operating systems]\r\nmulti(0)disk(0)rdisk(0)partition(1)\\WINDOWS="Microsoft Windows XP Professional" '
      '/noexecute=optin /fastdetect\r\n')


class BootIni(unittest.TestCase):
    def test_adds_one_line_after_the_last_entry(self):
        added = xp.add_entry(XP)
        self.assertEqual(added, XP + 'C:\\g2ldr.mbr="Dross"\r\n')
        self.assertEqual(xp.remove_entry(added), XP)

    def test_adding_twice_changes_nothing(self):
        self.assertEqual(xp.add_entry(xp.add_entry(XP)), xp.add_entry(XP))

    def test_keeps_the_default_and_timeout(self):
        added = xp.add_entry(XP)
        self.assertIn('default=multi(0)disk(0)rdisk(0)partition(1)\\WINDOWS\r\n', added)
        self.assertIn('timeout=30\r\n', added)

    def test_a_menu_that_never_shows_gets_ten_seconds(self):
        added = xp.add_entry(XP.replace('timeout=30', 'timeout=0'))
        self.assertIn('timeout=10\r\n', added)

    def test_entry_goes_in_operating_systems_not_after_a_later_section(self):
        text = XP + '[other]\r\nkey=value\r\n'
        added = xp.add_entry(text)
        self.assertEqual(added, XP + 'C:\\g2ldr.mbr="Dross"\r\n' + '[other]\r\nkey=value\r\n')

    def test_file_without_a_final_newline(self):
        added = xp.add_entry(XP.rstrip('\r\n'))
        self.assertTrue(added.endswith('/fastdetect\r\nC:\\g2ldr.mbr="Dross"'))

    def test_refuses_a_file_without_entries(self):
        with self.assertRaises(ValueError):
            xp.add_entry('[boot loader]\r\ntimeout=30\r\n')

    def test_end_halt_reaches_every_dross_entry(self):
        cfg = xp.grub_cfg(halt=True)
        self.assertNotIn('multiboot /dross/kernel\n', cfg)
        self.assertEqual(cfg.count('multiboot /dross/kernel end=halt\n'), xp.grub_cfg().count('multiboot /dross/kernel\n'))

    def test_acpi_tables_from_a_registry_export(self):
        export = ('Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\HARDWARE\\ACPI]\r\n\r\n'
                  '[HKEY_LOCAL_MACHINE\\HARDWARE\\ACPI\\DSDT\\PTLTD_\\Ozzy\\06040000]\r\n'
                  '"00000000"=hex:44,53,44,54,10,\\\r\n  00,00,00\r\n\r\n'
                  '[HKEY_LOCAL_MACHINE\\HARDWARE\\ACPI\\FADT\\PTLTD_\\Ozzy\\06040000]\r\n'
                  '"00000000"=hex:46,41,43,50\r\n')
        self.assertEqual(list(xp.tables(export)), [('DSDT', b'DSDT\x10\x00\x00\x00'), ('FADT', b'FACP')])

    def test_grub_cfg_has_dross_and_a_way_back(self):
        cfg = xp.grub_cfg()
        self.assertIn('multiboot /dross/kernel', cfg)
        self.assertIn('module /dross/bundle', cfg)
        self.assertIn('ntldr /ntldr', cfg)


if __name__ == '__main__':
    unittest.main()
