import base64
import copy
import hashlib
import io
import json
from pathlib import Path
import struct
import tempfile
import tarfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import indite_install
import mac_remote


def remote_namespace():
    namespace = {**vars(mac_remote), '__name__':'indite_install_test'}
    exec(compile((indite_install.HERE/'indite_install_remote.py').read_bytes(),
                 'indite_install_remote.py','exec'), namespace)
    return namespace


def bundle(names, source='b'*40):
    data = bytearray(b'MZ'+bytes(62)+b'DROSSBND')
    for name in sorted(names):
        encoded = name.encode(); payload = b'fixture'
        if name == 'rootfs.tar':
            stream = io.BytesIO(); manifest = json.dumps({'source_sha':source}).encode()
            with tarfile.open(fileobj=stream,mode='w') as archive:
                item = tarfile.TarInfo('etc/dross-build.json'); item.size=len(manifest)
                archive.addfile(item,io.BytesIO(manifest))
            payload = stream.getvalue()
        data.extend(struct.pack('<H',len(encoded))+encoded+struct.pack('<Q',len(payload))+payload)
    return bytes(data)+b'\0\0'


class Images(unittest.TestCase):
    def test_rejects_trace_seed_and_truncated_extent(self):
        ns = remote_namespace()
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/'image'
            path.write_bytes(bundle(ns['FULL_MODULES']))
            self.assertEqual(set(ns['ordinary_image'](path)),ns['FULL_MODULES'])
            ns['ordinary_image'](path,'b'*40)
            with self.assertRaisesRegex(ValueError,'embedded build source'): ns['ordinary_image'](path,'c'*40)
            for name in ('boot.trace','entropy.seed','boot.return','boot.return.status','watchdog.seconds'):
                path.write_bytes(bundle(ns['FULL_MODULES']|{name}))
                with self.assertRaisesRegex(ValueError,'test/boot policy'): ns['ordinary_image'](path)
            path.write_bytes(bundle(ns['FULL_MODULES'])[:-6])
            with self.assertRaises(ValueError): ns['ordinary_image'](path)

    def test_the_desktop_graphs_image_is_complete(self):
        # The modules of `cargo xtask build indite` at 725347898f27 (2026-11-23): the launcher's programs are one pack.
        built = ('init pcid usbd fsd unixd serviced powerd acpid dross.elf gpud ethd unix-netd unix-terminal-bridge '
                 'oscar-windowd-gpu busybox rootfs.tar audio-check oscar-gpuhang oscar-lichess-public-probe oscar-resourced '
                 'oscar-settingsd oscar-tray vulkan-radv apps.conf oscar-session oscar-launcher oscar-windowd init.conf '
                 'boot-display launcher-programs.pack').split()
        ns = remote_namespace()
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/'image'
            path.write_bytes(bundle(built))
            self.assertEqual(set(ns['ordinary_image'](path,'b'*40)),set(built))
            path.write_bytes(bundle([n for n in built if n != 'launcher-programs.pack']))
            with self.assertRaisesRegex(ValueError,'incomplete'): ns['ordinary_image'](path)

    def test_loader_arms_and_reads_back_exact_linux_selector_before_chainload(self):
        selector = 'gnulinux-advanced-uuid>gnulinux-7.3.0-rc7-p2p-s2-advanced-uuid'
        cfg = indite_install.loader_config('8500a2ba-78d3-4fda-a420-6312c2cf22c5','a'*32,selector)
        self.assertLess(cfg.index('save_env'),cfg.index('load_env'))
        self.assertLess(cfg.index('load_env'),cfg.index('chainloader'))
        self.assertIn("if [ \"$next_entry\" = '"+selector+"' ]; then",cfg)
        self.assertIn('/var/lib/dross/indite/releases/'+'a'*32+'/DROSS.EFI',cfg)
        with self.assertRaises(ValueError): indite_install.loader_config('x','a'*32,selector)
        with self.assertRaises(ValueError): indite_install.loader_config('a'*36,'a'*32,"bad'; reboot")


class YieldCleanup(unittest.TestCase):
    def test_yield_rejects_install_select_but_allows_owned_unselect_rollback(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp); receipt = {'token':'a'*32}
            status = SimpleNamespace(stdout=json.dumps({'you':{'id':12,'state':'running','yield_requested':True}}))
            with patch.dict(indite_install.os.environ, GPUQ_TICKET='12'), \
                 patch.object(indite_install.controller_identity,'inspect',return_value={'same':'controller'}), \
                 patch.object(indite_install.subprocess,'run',return_value=status), \
                 patch.object(indite_install.run_manifest,'artifact_info',return_value={'size':2<<20,'sha256':'c'*64}), \
                 patch.object(indite_install,'output',return_value=out), \
                 patch.object(indite_install.Remote,'action',return_value={'cleaned':True}) as action:
                with self.assertRaisesRegex(RuntimeError,'yield'):
                    indite_install.install('image','b'*40,'c'*64,out,12)
                with self.assertRaisesRegex(RuntimeError,'yield'):
                    indite_install.select(receipt,out,12)
                action.assert_not_called()
                self.assertTrue(indite_install.rollback(receipt,out,12)['cleaned'])
                self.assertTrue(indite_install.unselect(receipt,{},out,12)['cleaned'])
                self.assertEqual([call.args[0] for call in action.call_args_list],['rollback','unselect'])
                with self.assertRaises(RuntimeError): indite_install.leased(13,cleanup=True)


class Transactions(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name).resolve(); self.ns = remote_namespace()
        self.store = self.base/'store'; self.store.mkdir()
        self.stub = self.base/'esp/EFI/dross/BOOTX64.EFI'; self.stub.parent.mkdir(parents=True)
        self.stub.write_bytes(b'original stub')
        self.grub = self.base/'grubenv'; self.grub.write_bytes(b'original raw environment')
        self.boot_id = self.base/'boot_id'; self.boot_id.write_text('same-boot')
        self.loader = b'new loader'; self.image = bundle(self.ns['FULL_MODULES'])
        self.before = {'root_uuid':'root-uuid','esp_files':self.inventory(None)}
        self.config = {'token':'a'*32,'source':'b'*40,'before':copy.deepcopy(self.before),
                       'loader_size':len(self.loader),'loader_sha256':hashlib.sha256(self.loader).hexdigest(),
                       'size':len(self.image),'sha256':hashlib.sha256(self.image).hexdigest()}
        self.addCleanup(patch.stopall)
        patch.dict(self.ns, STORE=self.store, STUB=self.stub, GRUBENV=self.grub, BOOT_ID=self.boot_id, store=lambda:'root-uuid',
                   unchanged=lambda before:before, file_inventory=self.inventory,
                   cmd=lambda args:'', os=SimpleNamespace(fsync=mac_remote.os.fsync,
                       statvfs=lambda path:SimpleNamespace(f_bavail=4<<30,f_frsize=1))).start()

    def inventory(self, ignored):
        return {str(p.relative_to(self.base/'esp')):{'bytes':p.stat().st_size,'sha256':mac_remote.digest(p)}
                for p in (self.base/'esp').rglob('*') if p.is_file()}

    def run_install(self, payload=None):
        data = self.loader+self.image if payload is None else payload
        with patch.object(mac_remote.sys,'stdin',SimpleNamespace(buffer=io.BytesIO(data))):
            return self.ns['install'](self.config)

    def test_install_retains_exact_backup_and_only_changes_stub(self):
        receipt = self.run_install()
        self.assertEqual(self.stub.read_bytes(),self.loader)
        self.assertEqual(Path(receipt['old_stub']).read_bytes(),b'original stub')
        self.assertEqual(Path(receipt['image']).read_bytes(),self.image)
        self.assertEqual(json.loads((self.store/'current.json').read_text()),receipt)
        self.assertEqual(self.inventory(None),receipt['installed_esp_files'])

    def test_bad_or_short_image_retains_input_and_leaves_esp_exact(self):
        for payload in (self.loader+b'bad',self.loader+self.image[:-1]+b'x'):
            with self.subTest(bytes=len(payload)):
                config = self.config.copy(); config['token'] = ('b' if len(payload)<100 else 'c')*32
                with patch.object(mac_remote.sys,'stdin',SimpleNamespace(buffer=io.BytesIO(payload))):
                    with self.assertRaises(ValueError): self.ns['install'](config)
                self.assertEqual(self.inventory(None),self.before['esp_files'])
                self.assertTrue((self.store/'releases'/config['token']/'DROSS.EFI').exists())

    def test_post_switch_failure_restores_previous_stub_and_pointer(self):
        previous = b'{"previous":"receipt"}\n'; (self.store/'current.json').write_bytes(previous)
        actual = self.ns['save_json']
        def fail_current(path, value):
            actual(path,value)
            if path == self.store/'current.json': raise RuntimeError('injected pointer-sync failure')
        with patch.dict(self.ns, save_json=fail_current):
            with self.assertRaisesRegex(RuntimeError,'injected'): self.run_install()
        self.assertEqual(self.inventory(None),self.before['esp_files'])
        self.assertEqual((self.store/'current.json').read_bytes(),previous)
        self.assertTrue((self.store/'releases'/self.config['token']/'DROSS.EFI').exists())

    def test_insufficient_esp_space_leaves_stub_and_retained_artifact(self):
        self.ns['os'].statvfs = lambda path:SimpleNamespace(f_bavail=1 if str(path)=='/boot/efi' else 4<<30,f_frsize=1)
        with self.assertRaisesRegex(ValueError,'persistent loader'): self.run_install()
        self.assertEqual(self.inventory(None),self.before['esp_files'])

    def test_persistent_image_needs_only_loader_space_on_esp(self):
        available = len(self.loader)+(16 << 20)
        self.ns['os'].statvfs = lambda path:SimpleNamespace(f_bavail=available if str(path)=='/boot/efi' else 4<<30,f_frsize=1)
        receipt = self.run_install()
        self.assertEqual(self.stub.read_bytes(),self.loader)
        self.assertEqual(Path(receipt['image']).read_bytes(),self.image)

    def test_insufficient_linux_space_keeps_esp_unchanged(self):
        self.ns['os'].statvfs = lambda path:SimpleNamespace(f_bavail=self.config['size']+self.config['loader_size']+(32<<20)-1,f_frsize=1)
        with self.assertRaisesRegex(ValueError,'insufficient Linux space'): self.run_install()
        self.assertEqual(self.inventory(None),self.before['esp_files'])

    def test_rejects_seed_before_switch(self):
        self.image = bundle(self.ns['FULL_MODULES']|{'entropy.seed'})
        self.config.update(size=len(self.image),sha256=hashlib.sha256(self.image).hexdigest())
        with self.assertRaisesRegex(ValueError,'entropy.seed'): self.run_install()
        self.assertEqual(self.inventory(None),self.before['esp_files'])

    def test_select_cannot_use_a_changed_installed_image(self):
        receipt = self.run_install(); Path(receipt['image']).write_bytes(b'corrupt')
        with self.assertRaisesRegex(ValueError,'installed file changed'):
            self.ns['select']({'receipt':receipt})

    def full_receipt(self):
        for key in ('hostname','kernel','boot_order','efibootmgr','grub_files','grub_file_snapshots',
                    'grub_custom_cfg','linux_entry','disk','esp','mounts'):
            self.config['before'][key] = {} if key != 'efibootmgr' else 'unchanged EFI state'
        self.config['before']['linux_entry'] = {'selector':'verified-current-linux'}
        self.config['before']['boot_id'] = 'same-boot'
        self.config['before']['return_policy'] = 'current-kernel-one-shot'
        self.config['before']['grub_env'] = {'next_entry':''}
        self.config['before']['grub_env_base64'] = base64.b64encode(b'original raw environment').decode()
        return self.run_install()

    def test_select_sets_only_dross_and_returns_fresh_linux_proof(self):
        receipt = self.full_receipt(); env = {'next_entry':''}
        def command(args):
            if args[0]=='grub-reboot':
                env['next_entry']=args[1]; self.grub.write_bytes(b'exact selected environment'); return ''
            if args[0]=='grub-editenv': return '\n'.join(k+'='+v for k,v in env.items())
            if args[0]=='efibootmgr': return receipt['before']['efibootmgr']
            return ''
        with patch.dict(self.ns, baseline=lambda config:copy.deepcopy(receipt['before']),cmd=command):
            result = self.ns['select']({'receipt':receipt})
        self.assertEqual(env,{'next_entry':'dross'})
        self.assertEqual(result['return_selector'],'verified-current-linux')
        self.assertEqual(result['before'],receipt['before'])

    def unselect_fixture(self):
        receipt = self.full_receipt(); before = receipt['before']
        self.grub.write_bytes(b'exact selected environment')
        selected = {'selected':'dross','source':receipt['source'],'sha256':receipt['sha256'],'before':before,
                    'selected_grub_env_base64':base64.b64encode(self.grub.read_bytes()).decode()}
        def command(args):
            if args[0]=='hostname': return before['hostname']
            if args[0]=='uname': return before['kernel']
            if args[0]=='findmnt': return before['root_uuid']
            if args[0]=='efibootmgr': return before['efibootmgr']
            if args[0]=='grub-editenv': return 'next_entry=dross'
            return ''
        actual_digest = self.ns['digest']
        def digest(path):
            for name,key in [('/etc/default/grub','defaults'),('/boot/grub/grub.cfg','cfg')]:
                if str(path)==name: return before['grub_files'].get(key)
            return actual_digest(path)
        before['grub_files'] = {'defaults':'default-hash','cfg':'cfg-hash'}
        (self.store/'current.json').write_text(json.dumps(receipt))
        return receipt, selected, {'cmd':command,'digest':digest,
                                  'read_custom_state':lambda *args:before['grub_custom_cfg']}

    def test_unselect_restores_exact_preboot_environment(self):
        receipt, selected, mocks = self.unselect_fixture()
        with patch.dict(self.ns, mocks):
            result = self.ns['unselect']({'receipt':receipt,'selection':selected})
        self.assertTrue(result['unselected'])
        self.assertEqual(self.grub.read_bytes(),b'original raw environment')

    def test_unselect_rejects_foreign_environment_or_new_linux_boot(self):
        receipt, selected, mocks = self.unselect_fixture()
        for file,data,match in [(self.grub,b'foreign raw change','environment changed'),
                                (self.boot_id,b'another-boot','same preboot Linux')]:
            with self.subTest(match=match):
                original = file.read_bytes(); file.write_bytes(data)
                with patch.dict(self.ns, mocks):
                    with self.assertRaisesRegex(ValueError,match):
                        self.ns['unselect']({'receipt':receipt,'selection':selected})
                self.assertEqual(file.read_bytes(),data)
                file.write_bytes(original)

    def test_selection_failure_restores_exact_raw_grub_environment(self):
        receipt = self.full_receipt(); grub = self.base/'grubenv'; grub.write_bytes(b'selected dross plus foreign value')
        def command(args):
            return 'next_entry=dross\nforeign=value' if args[0]=='grub-editenv' else ''
        with patch.dict(self.ns, baseline=lambda config:copy.deepcopy(receipt['before']),cmd=command,GRUBENV=grub):
            with self.assertRaisesRegex(ValueError,'selection mismatch'): self.ns['select']({'receipt':receipt})
        self.assertEqual(grub.read_bytes(),b'original raw environment')

    def test_explicit_rollback_restores_stub_and_keeps_image(self):
        receipt = self.full_receipt()
        with patch.dict(self.ns, inspect_host=lambda *args:receipt['before']):
            result = self.ns['rollback']({'receipt':receipt})
        self.assertTrue(result['restored'])
        self.assertEqual(self.inventory(None),self.before['esp_files'])
        self.assertFalse((self.store/'current.json').exists())
        self.assertEqual(Path(receipt['image']).read_bytes(),self.image)


if __name__ == '__main__': unittest.main()
