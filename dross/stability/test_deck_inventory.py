import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch
from deck_inventory import inventory, mounts, USB_SERIAL, USB_GPT, ESP_PART, DATA_PART


class DeckInventoryTests(unittest.TestCase):
    def result(self, code=0, stdout='', stderr=''):
        return subprocess.CompletedProcess([], code, stdout, stderr)

    def test_findmnt_exit_one_is_empty_only_when_no_error(self):
        self.assertEqual(mounts('/dev/usb1', lambda *a, **k: self.result(1)), [])
        for response in (self.result(1, stderr='permission denied'), self.result(2), self.result(1, stdout='/mnt')):
            with self.assertRaises(RuntimeError):
                mounts('/dev/usb1', lambda *a, **k: response)
        self.assertEqual(mounts('/dev/usb1', lambda *a, **k: self.result(stdout='/run/media/deck/DROSSDATA\n')), ['/run/media/deck/DROSSDATA'])

    @patch('deck_inventory.Path.read_text', return_value='steamdeck\n')
    def test_inventory_rejects_wrong_disk_and_existing_bootnext(self, hostname):
        partitions = [dict(path='/dev/sdb1', type='part', partuuid=ESP_PART, fstype='vfat', uuid='1E41-5AEB', size=8589934592),
                      dict(path='/dev/sdb2', type='part', partuuid=DATA_PART, fstype='ext4', uuid='5427c868-97ce-40d8-8ada-0cab94b35735', size=119408689152)]
        disk = dict(path='/dev/sdb', type='disk', serial=USB_SERIAL, tran='usb', pttype='gpt', ptuuid=USB_GPT, size=128000000000, children=partitions)
        def run(cmd, **kwargs):
            if cmd[0] == 'hostname': raise FileNotFoundError('SteamOS has no hostname command')
            if cmd[0] == 'efibootmgr': return self.result(stdout='BootCurrent: 0000\nBootOrder: 0000,2001\nBoot0000* SteamOS\n')
            if cmd[0] == 'lsblk': return self.result(stdout=json.dumps({'blockdevices': [disk]}))
            if cmd[0] == 'findmnt': return self.result(1)
            raise AssertionError(cmd)
        result = inventory(run, 'fresh-boot-id')
        self.assertEqual(result['esp']['mounts'], [])
        self.assertEqual(result['data']['mounts'], [])
        disk['tran'] = 'nvme'
        with self.assertRaises(ValueError): inventory(run, 'fresh-boot-id')
        disk['tran'] = 'usb'
        def next_run(cmd, **kwargs):
            if cmd[0] == 'efibootmgr': return self.result(stdout='BootNext: 0001\n')
            return run(cmd, **kwargs)
        with self.assertRaises(ValueError): inventory(next_run, 'fresh-boot-id')

    def test_missing_hostname_file_stops_before_commands(self):
        def run(*args, **kwargs):
            self.fail('inventory must stop before querying devices or firmware')
        with patch('deck_inventory.Path.read_text', return_value='\n'):
            with self.assertRaisesRegex(ValueError, 'missing host identity'):
                inventory(run, 'fresh-boot-id')
        with patch('deck_inventory.Path.read_text', side_effect=FileNotFoundError):
            with self.assertRaises(FileNotFoundError):
                inventory(run, 'fresh-boot-id')


if __name__ == '__main__': unittest.main()
