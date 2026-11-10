import base64
import hashlib
import io
from pathlib import Path
import tempfile
import unittest
import copy
import subprocess
from unittest.mock import patch
import deck_remote
import re


class DataMountTests(unittest.TestCase):
    def setUp(self):
        self.info = {'hostname': 'steamdeck', 'boot_id': 'same-boot',
                     'esp': {'path': '/dev/known-usb1', 'mounts': []},
                     'data': {'path': '/dev/known-usb2', 'mounts': ['/run/media/deck/DROSSDATA']}}
        self.commands = []

    def unmount(self, args):
        self.commands.append(args)
        self.info['data']['mounts'] = []

    def invoke(self, users):
        with patch.object(deck_remote, 'inventory', side_effect=lambda: copy.deepcopy(self.info), create=True), patch.object(deck_remote.subprocess, 'run', return_value=users), patch.object(deck_remote, 'cmd', side_effect=self.unmount):
            return deck_remote.inventory_unmounted()

    def test_only_known_idle_data_mount_is_unmounted(self):
        result = self.invoke(subprocess.CompletedProcess([], 1, '', ''))
        self.assertEqual(result['data']['mounts'], [])
        self.assertEqual(self.commands, [['umount', '/dev/known-usb2']])

    def test_busy_or_unknown_users_never_unmount(self):
        for result in [subprocess.CompletedProcess([], 0, '123', ''),
                       subprocess.CompletedProcess([], 1, '', 'permission denied'),
                       subprocess.CompletedProcess([], 2, '', '')]:
            with self.assertRaisesRegex(ValueError, 'busy or'):
                self.invoke(result)
        self.assertEqual(self.commands, [])

    def test_other_mounts_are_never_unmounted(self):
        self.info['data']['mounts'] = ['/somewhere-else']
        with self.assertRaisesRegex(ValueError, 'unexpected'):
            self.invoke(subprocess.CompletedProcess([], 1, '', ''))
        self.info['esp']['mounts'] = ['/boot']
        with self.assertRaisesRegex(ValueError, 'ESP is already mounted'):
            self.invoke(subprocess.CompletedProcess([], 1, '', ''))
        self.assertEqual(self.commands, [])

    def test_changed_identity_after_unmount_is_rejected(self):
        def unmount(args):
            self.unmount(args)
            self.info['boot_id'] = 'another-boot'
        with patch.object(deck_remote, 'inventory', side_effect=lambda: copy.deepcopy(self.info), create=True), patch.object(deck_remote.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1, '', '')), patch.object(deck_remote, 'cmd', side_effect=unmount):
            with self.assertRaisesRegex(ValueError, 'inventory changed'):
                deck_remote.inventory_unmounted()


class RemoteTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(); self.addCleanup(self.tmp.cleanup)
        self.mount = Path(self.tmp.name); (self.mount/'EFI/DROSS').mkdir(parents=True)
        (self.mount/'EFI/DROSS/DROSS.EFI').write_bytes(b'original EFI')
        (self.mount/'DROSS-BOOT.LOG').write_bytes(b'original trace')
        self.raw = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBootD030* existing\n'
        self.next = None; self.entry = None; self.pxe = {}; self.boot_id = 'a'*8+'-'+'b'*4+'-'+'c'*4+'-'+'d'*4+'-'+'e'*12
        self.token = '1'*32; self.image = b'finite image'; self.number = 'D031'
        self.config = {'token': self.token, 'entry': self.number, 'size': len(self.image),
                       'sha256': hashlib.sha256(self.image).hexdigest()}
        self.patches = [patch.object(deck_remote, 'inventory', self.inventory, create=True),
                        patch.object(deck_remote, 'mount_esp', lambda info, token: self.mount),
                        patch.object(deck_remote, 'unmount_esp', lambda mount: None),
                        patch.object(deck_remote, 'cmd', self.cmd)]
        for item in self.patches: item.start(); self.addCleanup(item.stop)
    def raw_state(self):
        return self.raw + (self.entry or '') + ''.join(self.pxe.values()) + (f'BootNext: {self.next}\n' if self.next else '')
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
        if '--bootorder' in args:
            self.raw = re.sub(r'^BootOrder: .*$', 'BootOrder: '+args[-1], self.raw, flags=re.M); return ''
        if '--delete-bootnext' in args: self.next = None; return ''
        if '--delete-bootnum' in args:
            number = args[args.index('--bootnum')+1]
            if number in self.pxe: del self.pxe[number]
            else: self.entry = None
            return ''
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
        self.assertEqual(base64.b64decode(receipt['run_trace_base64']), b'new guest trace')
        self.assertEqual((self.mount/'DROSS-BOOT.LOG').read_bytes(), b'original trace')
        self.assertEqual((self.mount/'EFI/DROSS/DROSS.EFI').read_bytes(), b'original EFI')
        self.assertFalse(folder.exists())
    # The firmware's own lines from results/hw-round-20261109/deck/cold-1/recovery/efi-before-recovery.txt.
    DOCK4 = ('Boot0001* EFI PXE 0 for IPv4 (A0-CE-C8-6F-E7-2D) \tPciRoot(0x0)/Pci(0x8,0x1)/Pci(0x0,0x3)/USB(1,0)/USB(2,0)/'
             'MAC(a0cec86fe72d,0)/IPv4(0.0.0.0,0,DHCP,0.0.0.0,0.0.0.0,0.0.0.0)RC\n      dp: 02 01 0c 00\n    data: 52 43\n')
    DOCK6 = ('Boot0002* EFI PXE 0 for IPv6 (A0-CE-C8-6F-E7-2D) \tPciRoot(0x0)/Pci(0x8,0x1)/Pci(0x0,0x3)/USB(1,0)/USB(2,0)/'
             'MAC(a0cec86fe72d,0)/IPv6([::],0,Static,[::],[::],64)RC\n      dp: 02 01 0c 00\n    data: 52 43\n')
    def test_new_dock_pxe_entries_are_kept_and_tolerated(self):
        self.stage(); self.next = None
        self.pxe = {'0001': self.DOCK4, '0002': self.DOCK6}
        pxe = copy.deepcopy(self.pxe)
        receipt = deck_remote.restore(self.config)
        self.assertTrue(receipt['restored'])
        self.assertEqual(receipt['dock_pxe_kept'], ['0001', '0002'])
        self.assertEqual(self.pxe, pxe)  # Kept: the firmware adds them again anyway.
        self.assertIsNone(self.entry)
        self.assertFalse((self.mount/'EFI'/('dross-run-'+self.token)).exists())
    def test_dock_pxe_lookalikes_keep_the_lease(self):
        dock4 = self.DOCK4
        for entry in [dock4.replace('a0cec86fe72d', '001122334455'),           # another adapter's path
                      dock4.replace('(A0-CE-C8-6F-E7-2D) ', '(A0-CE-C8-6F-E7-2D) custom '),
                      dock4.replace('MAC(a0cec86fe72d,0)/IPv4(', 'MAC(a0cec86fe72d,0)/IPv6('),  # label and path disagree
                      dock4.replace('IPv4(0.0.0.0,0,DHCP,0.0.0.0,0.0.0.0,0.0.0.0)RC', 'HD(1,GPT,x)/\\EFI\\X.EFI')]:
            self.setUp(); self.stage(); self.next = None
            self.pxe = {'0001': entry}
            with self.assertRaisesRegex(ValueError, 'unrelated EFI settings differ'):
                deck_remote.restore(self.config)
            self.assertEqual(self.pxe, {'0001': entry})
            self.assertTrue((self.mount/'EFI'/('dross-run-'+self.token)).exists())
    def test_dock_pxe_in_boot_order_keeps_the_lease(self):
        self.stage(); self.next = None
        self.pxe = {'0001': self.DOCK4}
        self.raw = self.raw.replace('BootOrder: 0000,2001', 'BootOrder: 0001,0000,2001')
        with self.assertRaisesRegex(ValueError, 'unrelated EFI settings differ'):
            deck_remote.restore(self.config)
    def test_dock_pxe_and_a_firmware_boot_order_move_of_a_dross_entry(self):
        self.raw = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBootD030* Dross Deck test\tHD(1)\n'
        self.stage(); self.next = None
        self.raw = self.raw.replace('BootOrder: 0000,2001', 'BootOrder: D030,0000,2001')
        self.pxe = {'0001': self.DOCK4, '0002': self.DOCK6}
        self.assertTrue(deck_remote.restore(self.config)['restored'])
        self.assertIn('BootOrder: 0000,2001\n', self.raw)
        self.assertEqual(set(self.pxe), {'0001', '0002'})
    def test_matching_pxe_label_does_not_authorize_an_unrelated_loader(self):
        self.stage(); self.next = None
        self.pxe = {'0007': 'Boot0007* EFI PXE 0 for IPv4 (A0-CE-C8-6F-E7-2D) custom user option\tHD(1,GPT,other)/\\EFI\\OTHER\\USER.EFI\n'}
        before = copy.deepcopy(self.pxe)
        with self.assertRaisesRegex(ValueError, 'unrelated EFI settings differ'):
            deck_remote.restore(self.config)
        self.assertEqual(self.pxe, before)
    def test_other_new_entries_still_keep_the_lease(self):
        self.stage(); self.next = None
        self.pxe = {'0003': 'Boot0003* EFI PXE 0 for IPv4 (00-11-22-33-44-55)\tPciRoot(0x0)/MAC\n'}
        with self.assertRaisesRegex(ValueError, 'unrelated EFI settings differ'): deck_remote.restore(self.config)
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
    def test_full_path_dross_entry_refuses_before_touching_anything(self):
        self.raw = ('BootCurrent: 0000\nBootOrder: D032,0000,2001\nBootD030* Dross Deck test\tHD(1,GPT,a)/\\EFI\\DROSS\\DROSS.EFI\n'
                    'BootD032* Dross SD\tPciRoot(0x0)/Pci(0x1,0x3)/Pci(0x0,0x0)/SD(0)/HD(1,GPT,b)/\\EFI\\DROSS\\SD-PRODUCTION.EFI\n')
        with patch.object(deck_remote, 'inventory_unmounted', side_effect=AssertionError('inventory touched')):
            with self.assertRaisesRegex(ValueError, 'D032 exists; the Deck firmware boots it ahead of SteamOS'):
                deck_remote.baseline(self.config)
        self.assertIsNone(self.next)
    def test_short_path_dross_entries_are_allowed(self):
        self.raw = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBootD030* Dross Deck test\tHD(1,GPT,a)/\\EFI\\DROSS\\DROSS.EFI\n'
        self.assertEqual(deck_remote.firmware_default_dross(self.raw), [])
        self.assertIn('boot_id', deck_remote.baseline(self.config))
    def test_firmware_moved_dross_entry_is_removed_from_boot_order_only(self):
        before = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBootD030* Dross Deck test\tHD(1)\n'
        self.assertEqual(deck_remote.dross_insertion(before, before.replace('0000,2001', 'D030,0000,2001')), '0000,2001')
        for after in [before.replace('0000,2001', '2001,0000'),
                      before.replace('0000,2001', 'D030,0000,2001').replace('BootCurrent: 0000', 'BootCurrent: 2001'),
                      before.replace('0000,2001', 'D031,0000,2001'),
                      before.replace('0000,2001', 'D030,0000,2001,D030'),
                      before]:
            self.assertIsNone(deck_remote.dross_insertion(before, after))
        foreign = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBoot0007* Windows\tHD(2)\n'
        self.assertIsNone(deck_remote.dross_insertion(foreign, foreign.replace('0000,2001', '0007,0000,2001')))
    def test_restore_undoes_a_firmware_boot_order_move_of_a_dross_entry(self):
        self.raw = 'BootCurrent: 0000\nBootOrder: 0000,2001\nBootD030* Dross Deck test\tHD(1)\n'
        self.stage(); self.next = None
        self.raw = self.raw.replace('BootOrder: 0000,2001', 'BootOrder: D030,0000,2001')
        self.assertTrue(deck_remote.restore(self.config)['restored'])
        self.assertIn('BootOrder: 0000,2001\n', self.raw)
    def test_changed_original_efi_never_deleted(self):
        self.stage(); self.next = None
        (self.mount/'EFI/DROSS/DROSS.EFI').write_bytes(b'changed elsewhere')
        with self.assertRaisesRegex(ValueError, 'original EFI changed'): deck_remote.restore(self.config)
        self.assertTrue((self.mount/'EFI'/('dross-run-'+self.token)).exists())


if __name__ == '__main__': unittest.main()
