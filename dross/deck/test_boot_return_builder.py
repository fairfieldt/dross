#!/usr/bin/env python3
"""Frozen named-SD return policy admission and actual bundle serialization, without hardware."""
import contextlib
import base64
import ipaddress
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import struct
import tempfile
import types
import unittest
from unittest.mock import patch
import build

spec=importlib.util.spec_from_file_location('return_desktop',Path(__file__).with_name('build-desktop.py'))
desktop=importlib.util.module_from_spec(spec);spec.loader.exec_module(desktop)
policy_tool=build.boot_return_policy


def policy():
    option=bytes.fromhex('0700000001000000040000007fff0400')
    raw={policy_tool.key('BootCurrent'):'BgAAAAAA',
         policy_tool.key('BootD032'):base64.b64encode(option).decode(),
         policy_tool.key('Boot0000'):base64.b64encode(option).decode()}
    return policy_tool.freeze({'raw_base64':raw,'boot_id':'fixture'},'D032','0000','1'*32)[0]


def native_init():
    header=bytearray(64);header[:7]=b'\x7fELF\x02\x01\x01';struct.pack_into('<HH',header,16,2,62)
    return bytes(header)+b'fresh-init-status-handoff-fixture'


def read_bundle(data):
    assert data[:8]==b'DROSSBND';at=8;files={}
    while True:
        size=struct.unpack_from('<H',data,at)[0];at+=2
        if not size:break
        name=data[at:at+size].decode();at+=size
        length=struct.unpack_from('<Q',data,at)[0];at+=8
        files[name]=data[at:at+length];at+=length
    assert at==len(data)
    return files


class ReturnBuilderTests(unittest.TestCase):
    def test_only_full_deck_sd_admits_the_frozen_policy(self):
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'boot.return';path.write_bytes(policy())
            args=types.SimpleNamespace(profile='deck',sd_data=True,check=False,boot_return_policy=path)
            args.boot_return_data=desktop.load_boot_return_policy(args)
            self.assertEqual(desktop.boot_modules(args),{'boot.return':policy()})
            for changes in [dict(sd_data=False),dict(check=True),dict(profile='indite')]:
                bad=types.SimpleNamespace(**{**vars(args),**changes})
                with self.assertRaises(ValueError):desktop.load_boot_return_policy(bad)
            full_check=types.SimpleNamespace(**{**vars(args),'check':True,'full_check':True})
            self.assertEqual(desktop.load_boot_return_policy(full_check),policy())
            path.write_bytes(policy()+b'extra')
            with self.assertRaises(ValueError):desktop.load_boot_return_policy(args)

    def test_existing_usb_and_check_profiles_keep_their_trace_and_no_policy(self):
        for sd,check in [(False,False),(False,True),(True,False),(True,True)]:
            args=types.SimpleNamespace(profile='deck',sd_data=sd,check=check,boot_return_policy=None)
            self.assertIsNone(desktop.load_boot_return_policy(args))
            self.assertEqual(desktop.boot_modules(args),{'boot.trace':b'1\n'})

    def test_mac_normal_bundle_omits_trace_but_check_bundle_retains_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)/'dross';out=root/'target/mac-desktop';target=out/'cargo'
            def put(path,data=b'fixture'):
                path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(data)
            native=target/'x86_64-unknown-none/release'
            for name in ['init','dross','pcid','usbd','unixd','fsd','serviced']:
                put(native/name,native_init() if name=='init' else b'fixture')
            for name in ['oscar-session','oscar-terminal','oscar-launcher','oscar-sessioncheck']:
                put(root/'desktop/target/x86_64-unknown-none/release'/name)
            for name in ['oscar-scanoutcheck','oscar-windowpowercheck']:
                put(root/'desktop/target/gpu-musl/bin'/name)
            for name in ['gpud','oscar-windowd-gpu']:
                put(root/'toolchain/target/build/x86_64-unknown-dross/release'/name)
            for name in ['oscar-vkcheck']:
                put(root/'toolchain/target/build/x86_64-unknown-dross/release'/name)
            put(root/'toolchain/target/modules/x86_64/vulkan-radv')
            for name in desktop.FONTS:put(root/'desktop/fonts'/name)
            put(root/'desktop/oscar/apps.conf')
            put(root/'unix/target/native/x86_64-unknown-none/release/unix-netd')
            put(root/'unix/target/native/x86_64-unknown-linux-musl/release/unix-terminal-bridge')
            put(root/'unix/target/src/busybox-1.37.0/busybox')
            put(out/'driver-cargo/x86_64-unknown-linux-musl/release/ethd')
            put(root/'target/deck-mesa/manifest.json',b'{}')
            put(target/'x86_64-unknown-uefi/release/dross-boot.efi',b'fixture-loader')
            for path in desktop.mac_firmware(root/'firmware'):put(path)
            for check in [False,True]:
                args=types.SimpleNamespace(profile='indite',data=False,check=check,full_check=False,
                    source_sha='a'*40,boot_return_data=None,trashcan=None,trashcan_in_place=False,
                    programs={'fixture-app':b'app'},firmware=root/'firmware',address=ipaddress.IPv4Interface('192.0.2.2/24'),
                    gateway=ipaddress.IPv4Address('192.0.2.1'))
                with patch.object(desktop,'ROOT',root),patch.object(desktop,'OUT',out), \
                     patch.object(desktop,'runtime_root',return_value=b'rootfs'),patch.object(build,'run'), \
                     contextlib.redirect_stdout(io.StringIO()):
                    desktop.stage_mac(args,root/'mesa',target)
                files=read_bundle((out/'bundle').read_bytes())
                manifest=json.loads((out/'manifest.json').read_text())
                self.assertEqual('boot.trace' in files,check)
                self.assertEqual('boot.trace' in manifest,check)
                self.assertEqual('entropy.seed' in files,check)
                self.assertEqual('entropy.seed' in manifest,check)
                self.assertNotIn('boot.return',files)
                self.assertEqual(desktop.boot_modules(args),{'boot.trace':b'1\n'} if check else {})

    def test_actual_bundle_and_manifest_contain_exact_init_and_frozen_policy(self):
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory);target=out/'cargo';loader=target/'x86_64-unknown-uefi/release/dross-boot.efi'
            loader.parent.mkdir(parents=True);loader.write_bytes(b'public-loader-fixture')
            files={'dross.elf':b'kernel','init':native_init(),
                   **desktop.boot_modules(types.SimpleNamespace(boot_return_data=policy()))}
            with patch.object(build,'run') as run,contextlib.redirect_stdout(io.StringIO()):
                build.package(files,target,out)
            packaged=read_bundle((out/'bundle').read_bytes());self.assertEqual(packaged,files)
            self.assertNotIn('boot.trace',packaged);self.assertNotIn('boot.return.status',packaged)
            manifest=json.loads((out/'manifest.json').read_text())
            for name in ['init','boot.return']:
                self.assertEqual(manifest[name],dict(bytes=len(files[name]),sha256=hashlib.sha256(files[name]).hexdigest()))
            self.assertEqual(run.call_args.kwargs['env']['DROSS_BUNDLE'],str(out/'bundle'))
            self.assertIn('dross-boot',run.call_args.args[0]);self.assertIn('bundle',run.call_args.args[0])

    def test_canonical_sd_stage_emits_the_armed_bundle_without_trace(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)/'dross';out=root/'target/deck-desktop';target=out/'cargo'
            def put(path,data=b'fixture'):
                path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(data)
            native=target/'x86_64-unknown-none/release'
            init=native_init()
            for name in ['init','dross','pcid','usbd','deck-watchdog','deck-input','deck-power','acpid','unixd','fsd','serviced']:
                put(native/name,init if name=='init' else b'fixture-'+name.encode())
            for name in ['oscar-session','oscar-terminal','oscar-launcher','oscar-keyboard']:
                put(root/'desktop/target/x86_64-unknown-none/release'/name)
            for name in ['oscar-windowd-gpu','oscar-scanoutcheck']:
                put(root/'desktop/target/gpu-musl/bin'/name)
            for name in ['gpud','oscar-windowd-gpu']:
                put(root/'toolchain/target/build/x86_64-unknown-dross/release'/name)
            for name in ['oscar-vkcheck']:
                put(root/'toolchain/target/build/x86_64-unknown-dross/release'/name)
            put(root/'toolchain/target/modules/x86_64/vulkan-radv')
            for name in desktop.FONTS:put(root/'desktop/fonts'/name)
            put(root/'desktop/oscar/apps.conf');put(root.parent/'driver/target/gpud-musl/bin/gpud')
            put(root/'unix/target/native/x86_64-unknown-none/release/unix-netd')
            put(root/'unix/target/native/x86_64-unknown-linux-musl/release/unix-terminal-bridge')
            put(root/'unix/target/src/busybox-1.37.0/busybox')
            put(out/'sd-cargo/x86_64-unknown-none/release/sdhcid')
            put(root/'target/deck-mesa/manifest.json',b'{}')
            for name in desktop.FW_NAMES:put(root/'firmware'/f'vangogh_{name}.bin')
            put(root.parent/'driver/platform/tests/data/steamdeck-lcd-discovery.bin')
            put(target/'x86_64-unknown-uefi/release/dross-boot.efi',b'fixture-loader')
            path=root/'frozen.return';path.write_bytes(policy())
            args=types.SimpleNamespace(profile='deck',data=True,sd_data=True,check=False,full_check=False,s3_cycles=None,wifi_credentials=None,
                source_sha='a'*40,boot_return_policy=path,display_core=False,programs={'fixture-app':b'app'},firmware=root/'firmware',
                address=ipaddress.IPv4Interface('192.0.2.2/24'),gateway=ipaddress.IPv4Address('192.0.2.1'))
            args.boot_return_data=desktop.load_boot_return_policy(args)
            with patch.object(desktop,'ROOT',root),patch.object(desktop,'OUT',out), \
                 patch.object(desktop,'runtime_root',return_value=b'rootfs'),patch.object(build,'run'), \
                 contextlib.redirect_stdout(io.StringIO()):
                desktop.stage(args,root/'mesa',target)
            files=read_bundle((out/'bundle').read_bytes())
            self.assertEqual(files['init'],init);self.assertEqual(files['boot.return'],policy())
            self.assertIn('sdhcid',files);self.assertNotIn('boot.trace',files);self.assertNotIn('boot.return.status',files)
            manifest=json.loads((out/'manifest.json').read_text())
            self.assertEqual(manifest['init']['sha256'],hashlib.sha256(init).hexdigest())
            self.assertEqual(manifest['boot.return']['sha256'],hashlib.sha256(policy()).hexdigest())

    def test_loader_owned_status_and_ambiguous_policy_names_never_reach_packaging(self):
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)
            for name in ['boot.return.status','boot.return.status\0untrusted','boot.return.status\0'+'x'*40,'boot.return\0extra']:
                with patch.object(build,'run') as run:
                    with self.assertRaises(ValueError):build.package({'dross.elf':b'kernel',name:b'forged'},out/'cargo',out)
                    run.assert_not_called();self.assertFalse((out/'bundle').exists())

    def test_policy_without_native_init_or_with_trace_is_rejected_before_outputs(self):
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)
            for additions in [{},{'init':b''},{'init':b'old init'},
                              {'init':native_init(),'boot.trace':b'1\n'}]:
                with patch.object(build,'run') as run:
                    with self.assertRaises(ValueError):build.package({'boot.return':policy(),**additions},out/'cargo',out)
                    run.assert_not_called();self.assertFalse((out/'bundle').exists())

    def test_frozen_parser_rejects_every_truncation_bad_lengths_and_zero_nonce(self):
        data=policy();self.assertEqual(policy_tool.parse_policy(data)['current'],'D032')
        for end in range(len(data)):
            with self.assertRaises(ValueError):policy_tool.parse_policy(data[:end])
        for corrupt in [data+b'x',data[:8]+bytes(16)+data[24:],data[:28]+b'\xff'*8+data[36:]]:
            with self.assertRaises(ValueError):policy_tool.parse_policy(corrupt)


if __name__=='__main__':unittest.main()
