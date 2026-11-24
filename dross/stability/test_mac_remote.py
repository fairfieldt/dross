import base64
import hashlib
import io
import json
from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch
import mac_remote


class MacRemoteTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name);self.mount=self.root/'esp';(self.mount/'EFI/BOOT').mkdir(parents=True)
        (self.mount/'EFI/BOOT/BOOTX64.EFI').write_bytes(b'original EFI')
        (self.mount/'DROSS-BOOT.LOG').write_bytes(b'old trace')
        self.grub=self.root/'grubenv';self.grub.write_bytes(json.dumps({'next_entry':''}).encode())
        self.raw='BootCurrent: 0000\nBootOrder: 0000,0080\nBoot0000* Linux\n'
        self.entry=None;self.next=None;self.token='a'*32;self.entrynum='D030';self.boot='old';self.custom={'present':False};self.grub_reboots=[];self.fail_bootnext=False
        self.image=b'test image';self.config={'target':'indite','token':self.token,'entry':self.entrynum,
             'size':len(self.image),'sha256':hashlib.sha256(self.image).hexdigest()}
        original_digest=mac_remote.digest
        def digest(path):
            if str(path)=='/etc/default/grub':return 'x'
            if str(path)=='/boot/grub/grub.cfg':return 'y'
            return original_digest(path)
        self.patches=[patch.object(mac_remote,'read_custom_state',lambda *a:dict(self.custom)),patch.object(mac_remote,'digest',digest),patch.object(mac_remote,'inspect_host',self.inspect),patch.object(mac_remote,'volume',lambda *x:(self.mount,False)),
                      patch.object(mac_remote,'finish_volume',lambda *x:None),patch.object(mac_remote,'cmd',self.cmd),
                      patch.object(mac_remote,'Path',self.path)]
        for item in self.patches:item.start();self.addCleanup(item.stop)
    def path(self, value):
        return self.grub if str(value)=='/boot/grub/grubenv' else Path(value)
    def efi(self):return self.raw+(self.entry or '')+(f'BootNext: {self.next}\n' if self.next else '')
    def env(self):return json.loads(self.grub.read_bytes())
    def inspect(self,target,policy=None):
        if self.next:raise ValueError('existing BootNext')
        return {'return_policy':policy or ('current-kernel-one-shot' if target=='indite' else 'normal-default'),'hostname':target,'boot_id':self.boot,'kernel':'kernel','root_uuid':'uuid','boot_order':'0000,0080',
                'efibootmgr':self.efi(),'grub_env':self.env(),'grub_env_base64':base64.b64encode(self.grub.read_bytes()).decode(),
                'grub_custom_cfg':dict(self.custom),'grub_file_snapshots':{'cfg':'eQ==','defaults':'eA=='},'grub_files':{'defaults':'x','cfg':'y'},'linux_entry':{'selector':'selected'},
                'disk':{'path':'/dev/sdb'},'esp':{'path':'/dev/sdb1'},'mounts':[]}
    def cmd(self,args,timeout=60):
        if args==['hostname']:return self.config['target']
        if args==['uname','-r']:return 'kernel'
        if args==['findmnt','-nro','UUID','/']:return 'uuid'
        if args[:2]==['lsblk','-nro']:return '1'
        if args==['efibootmgr','-v']:return self.efi()
        if '--create-only' in args:
            loader=args[args.index('--loader')+1];self.entry=f'Boot{self.entrynum}* Dross {self.token}\t{loader}\n';return ''
        if '--bootnext' in args:
            if self.fail_bootnext:raise RuntimeError('injected selection failure')
            self.next=args[-1];return ''
        if '--delete-bootnext' in args:self.next=None;return ''
        if '--delete-bootnum' in args:self.entry=None;return ''
        if args[0]=='grub-reboot':
            self.grub_reboots.append(args[1]);self.grub.write_bytes(json.dumps({'next_entry':args[1]}).encode());return ''
        if args[0]=='grub-editenv':return '\n'.join(k+'='+v for k,v in self.env().items())
        raise AssertionError(args)
    def stage(self, data=None):
        self.config['before']=mac_remote.take_snapshot(self.config)
        incoming=io.TextIOWrapper(io.BytesIO(self.image if data is None else data))
        with patch.object(mac_remote.sys,'stdin',incoming):return mac_remote.stage(self.config)
    def test_image_is_fsynced_before_boot_selection(self):
        calls=[];original=self.cmd
        def command(args,timeout=60):
            if '--bootnext' in args:self.assertEqual(calls,['image-fsync'])
            return original(args,timeout)
        with patch.object(mac_remote.os,'fsync',side_effect=lambda fd:calls.append('image-fsync')),patch.object(mac_remote,'cmd',command):
            self.stage()
        self.assertEqual(calls,['image-fsync'])
    def test_snapshot_does_not_require_space_for_an_image_but_stage_does(self):
        # Installed images live on ext4; the shared read-only host proof must
        # still work when a temporary full image would not fit on the ESP.
        self.config['size'] = 700 << 20
        with patch.object(mac_remote.os,'statvfs',return_value=SimpleNamespace(f_bavail=32<<20,f_frsize=1)):
            before = mac_remote.take_snapshot(self.config)
            self.config['before'] = before
            with self.assertRaisesRegex(ValueError,'insufficient EFI space'):
                mac_remote.stage(self.config)
        self.assertEqual(mac_remote.file_inventory(self.mount),before['esp_files'])
        self.assertIsNone(self.entry);self.assertIsNone(self.next)
        self.assertFalse((self.mount/'EFI'/('dross-run-'+self.token)).exists())
    def test_image_fsync_failure_prevents_boot_selection_and_restores(self):
        with patch.object(mac_remote.os,'fsync',side_effect=OSError('injected image flush failure')):
            with self.assertRaisesRegex(OSError,'image flush'):self.stage()
        self.assertIsNone(self.entry);self.assertIsNone(self.next)
        self.assertTrue(mac_remote.restore(self.config)['restored'])
        self.assertFalse((self.mount/'EFI'/('dross-run-'+self.token)).exists())

    def test_enlight_current_policy_uses_one_shot_and_restores_exact_baseline(self):
        self.config.update(target='enlight',return_policy='current-kernel-one-shot')
        self.stage();self.assertEqual(self.grub_reboots,['selected'])
        self.assertEqual(self.env()['next_entry'],'selected')
        before_bytes=base64.b64decode(self.config['before']['grub_env_base64'])
        self.next=None;self.boot='new'
        self.assertTrue(mac_remote.restore(self.config)['restored'])
        self.assertEqual(self.grub.read_bytes(),before_bytes)
        self.assertEqual(self.efi(),self.raw)
    def test_consumed_one_shot_restores_original_environment_bytes(self):
        self.config.update(target='enlight',return_policy='current-kernel-one-shot')
        original=self.grub.read_bytes();self.stage();self.next=None;self.boot='new'
        self.grub.write_bytes(b'{}  ')
        self.assertTrue(mac_remote.restore(self.config)['restored'])
        self.assertEqual(self.grub.read_bytes(),original)
    def test_changed_configuration_prevents_environment_rewrite(self):
        self.config.update(target='enlight',return_policy='current-kernel-one-shot')
        self.stage();self.next=None;prior=self.grub.read_bytes()
        original_digest=mac_remote.digest
        with patch.object(mac_remote,'digest',side_effect=lambda path:'foreign' if str(path)=='/boot/grub/grub.cfg' else original_digest(path)):
            with self.assertRaisesRegex(ValueError,'GRUB configuration changed'):mac_remote.restore(self.config)
        self.assertEqual(self.grub.read_bytes(),prior)

    def test_enlight_old_default_policy_does_not_set_one_shot(self):
        self.config.update(target='enlight',return_policy='normal-default')
        self.stage();self.assertEqual(self.grub_reboots,[])
        self.assertEqual(self.env(),{'next_entry':''})
    def test_selection_failure_restores_partial_current_one_shot(self):
        self.config.update(target='enlight',return_policy='current-kernel-one-shot');self.fail_bootnext=True
        with self.assertRaisesRegex(RuntimeError,'selection'):self.stage()
        self.assertEqual(self.env()['next_entry'],'selected')
        self.assertTrue(mac_remote.restore(self.config)['restored'])
        self.assertEqual(self.env(),{'next_entry':''})
    def test_changed_custom_snapshot_prevents_environment_rewrite(self):
        self.config.update(target='enlight',return_policy='current-kernel-one-shot');self.stage();self.next=None
        self.custom={'present':True,'sha256':'foreign'}
        prior=self.grub.read_bytes()
        with self.assertRaisesRegex(ValueError,'custom configuration'):mac_remote.restore(self.config)
        self.assertEqual(self.grub.read_bytes(),prior)

    def test_stage_return_restores_exact_grub_trace_and_efi(self):
        self.stage();self.assertEqual(self.next,self.entrynum)
        self.next=None;self.boot='new';(self.mount/'DROSS-BOOT.LOG').write_bytes(b'new trace')
        receipt=mac_remote.restore(self.config)
        self.assertTrue(receipt['restored']);self.assertEqual(self.efi(),self.raw)
        self.assertEqual(self.grub.read_bytes(),json.dumps({'next_entry':''}).encode())
        self.assertEqual((self.mount/'DROSS-BOOT.LOG').read_bytes(),b'old trace')
        self.assertFalse((self.mount/'EFI'/('dross-run-'+self.token)).exists())
    def test_partial_image_failure_removes_only_owned_files(self):
        with self.assertRaisesRegex(ValueError,'image hash'):self.stage(b'bad')
        self.assertTrue(mac_remote.restore(self.config)['restored'])
        self.assertEqual((self.mount/'EFI/BOOT/BOOTX64.EFI').read_bytes(),b'original EFI')
    def test_foreign_efi_entry_is_never_removed(self):
        self.stage();self.entry=f'Boot{self.entrynum}* foreign\t\\EFI\\other.efi\n'
        with self.assertRaisesRegex(ValueError,'foreign EFI'):mac_remote.restore(self.config)
        self.assertIsNotNone(self.entry);self.assertEqual(self.next,self.entrynum)
    def test_unrelated_grub_changes_are_never_overwritten(self):
        self.stage();self.next=None;self.grub.write_bytes(json.dumps({'next_entry':'selected','saved_entry':'foreign'}).encode())
        with self.assertRaisesRegex(ValueError,'unrelated GRUB'):mac_remote.restore(self.config)
        self.assertEqual(self.env()['saved_entry'],'foreign')

if __name__=='__main__':unittest.main()
