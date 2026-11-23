#!/usr/bin/env python3
"""CPU-only admission fixtures/CLI refusals; no device imports or hardware."""
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tarfile
import tempfile
sys.dont_write_bytecode=True
HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE))
import urgent_low_qualification as q
from power_checklist import BUNDLE_PROGRAMS, check_bundle
spec=importlib.util.spec_from_file_location('pair_pack',HERE.parents[1]/'rv64/pack.py')
packing=importlib.util.module_from_spec(spec);spec.loader.exec_module(packing)
def elf(payload,base):
    d=bytearray(120);d[:7]=b'\x7fELF\x02\x01\x01';struct.pack_into('<HHIQQQIHHHHHH',d,16,2,183,1,base,64,0,0,64,56,1,0,0,0)
    struct.pack_into('<IIQQQQQQ',d,64,1,5,120,base,base,len(payload),len(payload),1)
    return bytes(d)+payload

def main():
    checks=[]
    def good(name,fn):fn();checks.append(name)
    def bad(name,fn):
        try:fn()
        except (ValueError,KeyError,OSError,TypeError):checks.append(name)
        else:raise AssertionError('accepted '+name)
    work=q.REPO/'target';work.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='urgent-loader-',dir=work)as directory:
        out=Path(directory);image=out/'kernel.Image';raw=out/'kernel.elf';bundle=out/'desktop.bundle';receipt=out/'qualification.json'
        # Synthetic assets only: real packet tests use unmodified pinned hashes.
        root_data=io.BytesIO()
        with tarfile.open(fileobj=root_data, mode='w'):
            pass
        root=root_data.getvalue();fw=b'CPU-only firmware fixture'
        q.ROOTFS_SHA=q.digest(root);q.FIRMWARE_SHA=q.digest(fw)
        actor=elf(b'\xc0\x03\x5f\xd6',0x1000)
        parts={n:actor for n in q.ACTORS};parts.update({'init.conf':(q.REPO/q.CONFIG).read_bytes(),'rootfs.tar':root,'tpmtfw-j413.bin':fw,'boot-epoch':b'123'})
        for _, name, marker in BUNDLE_PROGRAMS:
            parts[name]=elf(marker,0x1000)
        parts[q.boot_profiles.MEMBER]=q.profiles(parts['init.conf'])
        bundle.write_bytes(packing.encode(parts.items()))
        def kernel(private):
            header=bytearray(64);header[56:60]=b'ARM\x64';struct.pack_into('<Q',header,24,10)
            return elf(bytes(header)+q.NORMAL+q.boot_profiles.KERNEL_MARKER+(q.MARKER if private else b'')+actor,0xffffffff80200000)
        commit=subprocess.check_output(['git','rev-parse','HEAD'],cwd=q.REPO,text=True).strip()
        value=dict(purpose=q.PURPOSE,cohort='urgent-window',features=q.FEATURES['urgent-window'],cpu_fixture=False,runtime_seconds=0,external_watchdog_seconds=60,native_high=False,source_projection_verified=True,source_commit=commit,source_hashes=q.source_hashes(commit),kernel_fingerprint={'features':json.dumps(q.FEATURES['urgent-window'])},configuration_sha256=q.CONFIG_SHA,embedded_init_sha256=q.digest(actor),modules={n:q.digest(b)for n,b in parts.items()})
        def reset(private=True):
            raw.write_bytes(kernel(private));image.write_bytes(q.flatten(raw.read_bytes()));bundle.write_bytes(packing.encode(parts.items()))
            value.update(elf_sha256=q.sha(raw),image_sha256=q.sha(image),bundle_sha256=q.sha(bundle))
        def check(v=None,runtime=0):
            receipt.write_text(json.dumps(value if v is None else v));return q.admit(image,bundle,receipt,raw,runtime)
        reset();good('exact private fixture',check);bad('private without optin',lambda:q.admit(image,bundle));bad('runtime feeding',lambda:check(runtime=1))
        assert check_bundle(bundle)
        bad('missing ELF',lambda:q.admit(image,bundle,receipt,None));bad('missing bundle',lambda:q.admit(image,None,receipt,raw))
        for key,val in [('purpose','other'),('cohort','other'),('features',[]),('features',['apple-urgent-low-qualification','audit-test']),('cpu_fixture',True),('native_high',True),('external_watchdog_seconds',30),('runtime_seconds',60),('source_commit','bad'),('source_hashes',{}),('source_projection_verified',False),('configuration_sha256','0'*64),('elf_sha256','0'*64),('image_sha256','0'*64),('bundle_sha256','0'*64),('modules',{}),('embedded_init_sha256','0'*64),('kernel_fingerprint',{'features':'["audit-test"]'})]:
            v=copy.deepcopy(value);v[key]=val;bad(key+str(val),lambda v=v:check(v))
        for profile in (q.boot_profiles.encode(()), q.boot_profiles.encode((q.boot_profiles.Profile.PLAYBACK,))):
            changed={**parts,q.boot_profiles.MEMBER:profile}
            bad('wrong SID2 profile',lambda:q.modules(packing.encode(changed.items())))
        bad('missing SID2 profile',lambda:q.modules(packing.encode(
            (name,data) for name,data in parts.items() if name!=q.boot_profiles.MEMBER)))
        for name,change in [('extra grants',lambda p:p.update({'init.conf':p['init.conf']+b'native extra @pci=pci\n'})),('extra actor',lambda p:p.update({'extra':actor})),('missing actor',lambda p:p.pop('apple-usbd')),('wrong firmware',lambda p:p.update({'tpmtfw-j413.bin':b'changed'})),('wrong root',lambda p:p.update({'rootfs.tar':b'changed'})),('not native',lambda p:p.update({'apple-smc':b'bad'}))]:
            changed=copy.deepcopy(parts);change(changed);bundle.write_bytes(packing.encode(changed.items()));v=copy.deepcopy(value);v['bundle_sha256']=q.sha(bundle);v['modules']={n:q.digest(b)for n,b in changed.items()};bad(name,lambda v=v:check(v))
        reset(False);bad('ordinary image under private manifest',check)
        control=copy.deepcopy(value);control.update(cohort='normal-control',features=[],kernel_fingerprint={'features':'[]'})
        good('exact paired normal control',lambda:check(control));good('generic normal unchanged',lambda:q.admit(image,None))
        reset(True);bad('private under control manifest',lambda:check(control))
        usb_config=(q.REPO/q.USB_OBSERVER_CONFIG).read_bytes()
        usb_parts={**parts,'init.conf':usb_config}
        usb_bundle=packing.encode(usb_parts.items())
        good('fixed USB observer graph',lambda:q.modules(usb_bundle,q.USB_OBSERVER_PURPOSE))
        bad('USB graph under wired receipt',lambda:q.modules(usb_bundle))
        bad('wired graph under USB receipt',lambda:q.modules(packing.encode(parts.items()),q.USB_OBSERVER_PURPOSE))
        bad('extra USB boot actor grant',lambda:q.modules(packing.encode(
            {**usb_parts,'init.conf':usb_config+b'native fsd @disk=block\n'}.items()),q.USB_OBSERVER_PURPOSE))
        raw.write_bytes(raw.read_bytes()+b'changed');bad('ELF mismatch',check);reset()
        image.write_bytes(image.read_bytes()+b'changed');v=copy.deepcopy(value);v['image_sha256']=q.sha(image);bad('independent flatten mismatch',lambda:check(v));reset()
        # Real CLI processes must reject before serial discovery, tools reads,
        # out creation, proxy imports or M1N1DEVICE handling.
        (out/'init.conf').write_bytes(parts['init.conf'])
        refusal_out=q.REPO/'results'/('refused-loader-'+out.name)
        for script in ['run.py','probe.py','capture-network.py']:
            command=[sys.executable,'-B',str(HERE/script),str(image),'--initrd',str(bundle),'--tools',str(out/'absent-tools')]
            if script=='capture-network.py':command=[sys.executable,'-B',str(HERE/script),'--inputs',str(out),'--ticket','0','--out',str(refusal_out),'--no-camera']
            if script=='run.py':command+=['--ticket','0','--port','NOT-A-DEVICE','--out',str(refusal_out)]
            env=dict(os.environ);env.pop('M1N1DEVICE',None)
            result=subprocess.run(command,env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
            assert result.returncode==2 and 'explicit qualification manifest'in result.stdout,result.stdout
            assert not refusal_out.exists();checks.append(script+' early refusal')
    print(json.dumps({'passed':True,'checks':checks,'scope':'Synthetic ELF/assets and actual source pins, plus actual CLI refusal processes. No device or native Apple evidence.'},indent=2))
if __name__=='__main__':main()
