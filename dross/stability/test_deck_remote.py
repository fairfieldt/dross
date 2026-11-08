import base64
import hashlib
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import deck_remote


class RemoteTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(); self.addCleanup(self.tmp.cleanup)
        self.mount = Path(self.tmp.name); (self.mount/'EFI/DROSS').mkdir(parents=True)
        (self.mount/'EFI/DROSS/DROSS.EFI').write_bytes(b'original EFI')
        (self.mount/'DROSS-BOOT.LOG').write_bytes(b'original trace')
        self.raw = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBootD030* existing\n'
        self.next = None; self.entry = None; self.boot_id = 'a'*8+'-'+'b'*4+'-'+'c'*4+'-'+'d'*4+'-'+'e'*12
        self.token = '1'*32; self.image = b'finite image'; self.number = 'D031'
        self.config = {'token': self.token, 'entry': self.number, 'size': len(self.image),
                       'sha256': hashlib.sha256(self.image).hexdigest()}
        self.patches = [patch.object(deck_remote, 'inventory', self.inventory, create=True),
                        patch.object(deck_remote, 'mount_esp', lambda info, token: self.mount),
                        patch.object(deck_remote, 'unmount_esp', lambda mount: None),
                        patch.object(deck_remote, 'cmd', self.cmd)]
        for item in self.patches: item.start(); self.addCleanup(item.stop)
    def raw_state(self):
        return self.raw + (self.entry or '') + (f'BootNext: {self.next}\n' if self.next else '')
    def inventory(self):
        if self.next: raise ValueError('existing BootNext')
        return {'hostname': 'deck', 'boot_id': self.boot_id, 'efibootmgr': self.raw_state(),
                'usb_serial': 'known', 'usb_ptuuid': 'known',
                'esp': {'path': '/dev/sdb1', 'mounts': []}, 'data': {'path': '/dev/sdb2', 'mounts': []}}
    def cmd(self, args):
        if args[:2] == ['lsblk', '-nro']: return 'sdb\n'
        if args == ['efibootmgr', '-v']: return self.raw_state()
        if '--create-only' in args:
            loader = args[args.index('--loader')+1]
            self.entry = f'Boot{self.number}* Dross {self.token}\t{loader}\n'; return ''
        if '--bootnext' in args: self.next = args[-1]; return ''
        if '--delete-bootnext' in args: self.next = None; return ''
        if '--delete-bootnum' in args: self.entry = None; return ''
        raise AssertionError(args)
    def stage(self, data=None):
        self.config['before'] = deck_remote.baseline(self.config)
        incoming = io.TextIOWrapper(io.BytesIO(self.image if data is None else data))
        with patch.object(deck_remote.sys, 'stdin', incoming): deck_remote.stage(self.config)
    def test_stage_boot_and_restore_original_trace_and_entries(self):
        self.stage(); folder = self.mount/'EFI'/('dross-run-'+self.token)
        self.assertEqual((folder/'BOOTX64.EFI').read_bytes(), self.image)
        self.assertEqual(self.next, self.number)
        self.next = None; self.boot_id = 'f'*8+'-'+'b'*4+'-'+'c'*4+'-'+'d'*4+'-'+'e'*12
        (self.mount/'DROSS-BOOT.LOG').write_bytes(b'new guest trace')
        receipt = deck_remote.restore(self.config)
        self.assertTrue(receipt['restored']); self.assertEqual(self.raw_state(), self.raw)
        self.assertEqual((self.mount/'DROSS-BOOT.LOG').read_bytes(), b'original trace')
        self.assertEqual((self.mount/'EFI/DROSS/DROSS.EFI').read_bytes(), b'original EFI')
        self.assertFalse(folder.exists())
    def test_partial_image_failure_rolls_back_only_owned_files(self):
        with self.assertRaisesRegex(ValueError, 'hash or size'): self.stage(b'partial')
        receipt = deck_remote.restore(self.config)
        self.assertTrue(receipt['restored'])
        self.assertFalse((self.mount/'EFI'/('dross-run-'+self.token)).exists())
        self.assertEqual((self.mount/'DROSS-BOOT.LOG').read_bytes(), b'original trace')
    def test_foreign_entry_is_never_removed(self):
        self.stage(); self.entry = f'Boot{self.number}* foreign\t\\EFI\\foreign.efi\n'
        with self.assertRaisesRegex(ValueError, 'not ours'): deck_remote.restore(self.config)
        self.assertIsNotNone(self.entry); self.assertEqual(self.next, self.number)
    def test_changed_original_efi_never_deleted(self):
        self.stage(); self.next = None
        (self.mount/'EFI/DROSS/DROSS.EFI').write_bytes(b'changed elsewhere')
        with self.assertRaisesRegex(ValueError, 'original EFI changed'): deck_remote.restore(self.config)
        self.assertTrue((self.mount/'EFI'/('dross-run-'+self.token)).exists())


if __name__ == '__main__': unittest.main()
