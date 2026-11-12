#!/usr/bin/env python3
"""CPU-only loader admission controls; no ports, devices, gpuq or m1n1 imports."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import sys
import tempfile
sys.dont_write_bytecode=True
spec=importlib.util.spec_from_file_location('restart_qualification',Path(__file__).with_name('restart_qualification.py'))
q=importlib.util.module_from_spec(spec);spec.loader.exec_module(q)

def main():
    checks=[]
    def good(name,fn):fn();checks.append({'case':name,'passed':True})
    def bad(name,fn):
        try:fn()
        except (ValueError,KeyError,OSError):checks.append({'case':name,'passed':True})
        else:raise AssertionError('accepted '+name)
    work=Path(__file__).resolve().parents[3]/'target';work.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='restart-loader-controls-',dir=work) as temporary:
        out=Path(temporary);image=out/'qualification.Image';ordinary=out/'normal.Image';bundle=out/'minimal.bundle';receipt=out/'qualification.json'
        header=bytearray(64);header[56:60]=b'ARM\x64';struct.pack_into('<Q',header,24,10)
        image.write_bytes(header+q.MARKER);ordinary.write_bytes(b'normal CPU-only image')
        def pack(parts):
            header=bytearray(4096);header[:8]=b'DROSSRV1';struct.pack_into('<Q',header,8,len(parts));payload=bytearray()
            for i,(name,data) in enumerate(parts.items()):
                at=16+i*80;header[at:at+len(name)]=name.encode();struct.pack_into('<QQ',header,at+64,4096+len(payload),len(data));payload+=data;payload+=bytes(-len(payload)%4096)
            return bytes(header+payload)
        elf=bytearray(64);elf[:6]=b'\x7fELF\x02\x01';struct.pack_into('<H',elf,18,183)
        parts={n:bytes(elf) for n in ['init','apple-smc','powerd','power-restartcheck']};parts.update({'init.conf':q.CONF.encode(),'boot-epoch':b'123456'})
        bundle.write_bytes(pack(parts))
        value={'cohort':'fixed-request','configuration_sha256':hashlib.sha256(q.CONF.encode()).hexdigest(),'purpose':q.PURPOSE,'features':['apple-restart-qualification'],'cpu_fixture':False,'external_watchdog_seconds':60,'runtime_seconds':0,'source_commit':'a'*40,'source_projection_verified':True,'image_sha256':q.sha(image),'bundle_sha256':q.sha(bundle),'modules':{n:hashlib.sha256(b).hexdigest() for n,b in parts.items()},'loader_sources':{n:q.sha(Path(q.__file__).parent/n) for n in q.LOADERS}}
        def check(v=value):receipt.write_text(json.dumps(v));q.admit(image,bundle,receipt,0)
        good('unchanged ordinary loader',lambda:q.admit(ordinary,None))
        bad('ordinary image plus qualification opt-in',lambda:q.admit(ordinary,bundle,receipt))
        bad('generic loader refuses qualification image',lambda:q.admit(image,bundle))
        good('explicit exact minimal qualification input',check)
        bad('runtime feeding refused',lambda:q.admit(image,bundle,receipt,1))
        bad('missing bundle refused',lambda:q.admit(image,None,receipt,0))
        for key,v in [('cohort','unknown'),('configuration_sha256','0'*64),('purpose','other'),('features',['audit-test','apple-restart-qualification']),('cpu_fixture',True),('external_watchdog_seconds',30),('runtime_seconds',60),('source_projection_verified',False),('source_commit','bad'),('image_sha256','0'*64),('bundle_sha256','0'*64),('loader_sources',{})]:
            changed=copy.deepcopy(value);changed[key]=v;bad('reject '+key,lambda changed=changed:check(changed))
        for name,mutate in [('extra watchdog module',lambda p:p.update({'apple-watchdog':bytes(elf)})),('extra USB module',lambda p:p.update({'apple-usbd':bytes(elf)})),('changed graph',lambda p:p.update({'init.conf':q.CONF.encode()+b'reboot\n'})),('missing module',lambda p:p.pop('powerd')),('non-A64 module',lambda p:p.update({'powerd':b'bad'}))]:
            changed=copy.deepcopy(parts);mutate(changed);bundle.write_bytes(pack(changed));v=copy.deepcopy(value);v['bundle_sha256']=q.sha(bundle);v['modules']={n:hashlib.sha256(b).hexdigest() for n,b in changed.items()};bad(name,lambda v=v:check(v))
        bundle.write_bytes(pack(parts))
        mislabeled=copy.deepcopy(value);mislabeled['cohort']='no-request-control'
        bad('positive bundle mislabeled control',lambda:check(mislabeled))
        control_parts=copy.deepcopy(parts);control_parts['init.conf']=q.CONTROL_CONF.encode();bundle.write_bytes(pack(control_parts))
        control=copy.deepcopy(value);control.update(cohort='no-request-control',configuration_sha256=hashlib.sha256(q.CONTROL_CONF.encode()).hexdigest(),bundle_sha256=q.sha(bundle),modules={n:hashlib.sha256(b).hexdigest() for n,b in control_parts.items()})
        good('exact no-request control cohort',lambda:check(control))
        mislabeled=copy.deepcopy(control);mislabeled['cohort']='fixed-request'
        bad('control bundle mislabeled positive',lambda:check(mislabeled))
        bad('control bundle with positive manifest',lambda:check(value))
        bundle.write_bytes(pack(parts))
        bad('positive bundle with control manifest',lambda:check(control))
    with tempfile.TemporaryDirectory(prefix='agx-loader-controls-',dir=work) as temporary:
        out=Path(temporary);image=out/'qualification.Image';bundle=out/'five.bundle';receipt=out/'five.json'
        header=bytearray(64);header[56:60]=b'ARM\x64';struct.pack_into('<Q',header,24,10);image.write_bytes(header+q.MARKER)
        elf=bytearray(64);elf[:6]=b'\x7fELF\x02\x01';struct.pack_into('<H',elf,18,183)
        executable={n:bytes(elf) for n in q.AGX_MODULES-{'init.conf','boot-epoch'}}
        for cohort,conf in q.AGX_COHORTS.items():
            parts={**executable,'init.conf':conf.encode(),'boot-epoch':b'123456'};bundle.write_bytes(pack(parts))
            value={'cohort':cohort,'configuration_sha256':hashlib.sha256(conf.encode()).hexdigest(),'purpose':q.PURPOSE,'features':['apple-restart-qualification'],'cpu_fixture':False,'external_watchdog_seconds':60,'runtime_seconds':0,'source_commit':'a'*40,'source_projection_verified':True,'image_sha256':q.sha(image),'bundle_sha256':q.sha(bundle),'modules':{n:hashlib.sha256(b).hexdigest() for n,b in parts.items()},'loader_sources':{n:q.sha(Path(q.__file__).parent/n) for n in q.LOADERS},**q.cohort_contract(cohort)}
            def check_agx(v=value):receipt.write_text(json.dumps(v));q.admit(image,bundle,receipt,0)
            good(cohort+' exact five',check_agx)
            bad(cohort+' generic loader',lambda:q.admit(image,bundle))
            bad(cohort+' old four module parser',lambda:q.modules(bundle.read_bytes(),'fixed-request'))
            for field in q.cohort_contract(cohort):
                wrong=copy.deepcopy(value);wrong.pop(field);bad(cohort+' missing '+field,lambda v=wrong:check_agx(v))
            wrong=copy.deepcopy(value);wrong['cohort']='fixed-request';bad(cohort+' mislabeled as RAM',lambda:check_agx(wrong))
            for other in q.AGX_COHORTS:
                if other==cohort:continue
                wrong=copy.deepcopy(value);wrong.update(cohort=other,**q.cohort_contract(other));bad(cohort+' swapped '+other,lambda v=wrong:check_agx(v))
            extra={**parts,'renderer':bytes(elf)};bundle.write_bytes(pack(extra));bad(cohort+' extra renderer',lambda:q.modules(bundle.read_bytes(),cohort));bundle.write_bytes(pack(parts))
            bad(cohort+' runtime1',lambda:q.admit(image,bundle,receipt,1))
            mixed=out/'mixed.Image';mixed.write_bytes(image.read_bytes()+q.NORMAL_MARKER);bad(cohort+' mixed kernel identity',lambda:q.admit(mixed,bundle,receipt,0))
    print(json.dumps({'cpu_only':True,'hardware_actions':0,'checks':checks,'passed':True},indent=2))
if __name__=='__main__':main()
