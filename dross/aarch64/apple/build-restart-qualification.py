#!/usr/bin/env python3
"""Build an immutable-source, exact-minimal J413 restart qualification candidate. No hardware action."""
import argparse
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import struct
import shlex
import tarfile

REPO = Path(__file__).resolve().parents[3]

def sha(path): return hashlib.sha256(Path(path).read_bytes()).hexdigest()
def module(name, path):
    spec=importlib.util.spec_from_file_location(name,path); result=importlib.util.module_from_spec(spec);spec.loader.exec_module(result);return result

def native_elf(data):
    if len(data)<64 or data[:7]!=b'\x7fELF\x02\x01\x01' or struct.unpack_from('<HH',data,16)!=(2,183):
        raise ValueError('Expected static AArch64 executable')
    entry,phoff=struct.unpack_from('<QQ',data,24)
    width,count=struct.unpack_from('<HH',data,54)
    if width!=56 or not count or phoff+width*count>len(data):raise ValueError('Invalid ELF program headers')
    loads=[]
    for i in range(count):
        kind,flags,offset,va,pa,size,memory,align=struct.unpack_from('<IIQQQQQQ',data,phoff+i*width)
        if kind in [2,3]:raise ValueError('Native executable has dynamic loader state')
        if kind==1:
            if size>memory or offset+size>len(data) or va+memory>=1<<64 or flags&3==3:raise ValueError('Invalid native segment')
            loads.append({'offset':offset,'address':va,'file_bytes':size,'memory_bytes':memory,'flags':flags})
    if not any(v['flags']&1 and v['address']<=entry<v['address']+v['memory_bytes'] for v in loads):raise ValueError('ELF entry is not executable')
    return {'entry':entry,'loads':loads,'sha256':hashlib.sha256(data).hexdigest(),'bytes':len(data)}

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--source-commit',required=True)
    p.add_argument('--work',type=Path,required=True)
    p.add_argument('--evidence',type=Path,required=True)
    a=p.parse_args();work=a.work.resolve();evidence=a.evidence.resolve()
    if not work.is_relative_to(REPO/'target') or work.exists():p.error('work must be a new directory under this checkout target/')
    if 'results' not in evidence.parts or 'target' in evidence.parts or evidence.exists():p.error('evidence must be new under primary results/')
    commit=subprocess.check_output(['git','rev-parse','--verify',a.source_commit+'^{commit}'],cwd=REPO,text=True).strip()
    source=work/'source';source.mkdir(parents=True);evidence.mkdir(parents=True)
    child=subprocess.Popen(['git','archive',commit,'dross','driver'],cwd=REPO,stdout=subprocess.PIPE)
    with tarfile.open(fileobj=child.stdout,mode='r|') as archive:archive.extractall(source,filter='data')
    if child.wait():raise RuntimeError('git archive failed')
    identities={}
    for item in subprocess.check_output(['git','ls-tree','-rz',commit,'dross','driver'],cwd=REPO).split(b'\0'):
        if not item:continue
        meta,name=item.split(b'\t');mode,kind,blob=meta.split()
        if kind!=b'blob':continue
        path=source/os.fsdecode(name);data=path.read_bytes()
        assert hashlib.sha1(b'blob '+str(len(data)).encode()+b'\0'+data).hexdigest()==blob.decode()
        identities[os.fsdecode(name)]=sha(path)
    q=module('restart_identity',source/'dross/aarch64/apple/restart_qualification.py')
    compact=module('restart_compact',source/'dross/rv64/module.py').compact
    pack=module('restart_pack',source/'dross/rv64/pack.py').pack
    receipt={'cohort':'fixed-request','purpose':q.PURPOSE,'source_commit':commit,'source_projection_verified':True,'sources':identities,
             'features':['apple-restart-qualification'],'cpu_fixture':False,'hardware_actions':0,
             'root_physical_admission_required':True,'external_watchdog_seconds':60,'runtime_seconds':0,
             'loader_sources':{name:sha(source/'dross/aarch64/apple'/name) for name in q.LOADERS},'commands':[]}
    def save():
        for path in [work/'qualification.json',evidence/'build.json']:path.write_text(json.dumps(receipt,indent=2)+'\n')
    def run(name,command,env=None):
        with (evidence/(name+'.log')).open('w') as out:
            status=subprocess.run(command,cwd=source/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT).returncode
        receipt['commands'].append({'name':name,'command':command,'env':env or {},'status':status});save()
        if status:raise RuntimeError(name+' failed; see evidence')
    receipt['toolchain']={name:subprocess.check_output([name,'--version'],text=True).strip() for name in ['cargo','rustc']}
    receipt['sdk_dependencies']={}
    registry_roots=set()
    for label,manifest in [('workspace',source/'dross/Cargo.toml'),('requester',source/'dross/user/powerd/tools/restartcheck/Cargo.toml')]:
        command=['cargo','metadata','--offline','--locked','--format-version','1','--manifest-path',str(manifest)]
        result=subprocess.run(command,cwd=source/'dross',stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        if result.returncode:raise RuntimeError(result.stderr)
        metadata=json.loads(result.stdout)
        registry_roots.update(Path(item['manifest_path']).resolve().parent for item in metadata['packages'] if item['source'] is not None)
        packages={item['name']:item for item in metadata['packages'] if item['source'] is None}
        expected={'dross-rt':source/'dross/user/rt/Cargo.toml','dross-abi':source/'dross/abi/Cargo.toml','powerd':source/'dross/user/powerd/Cargo.toml','apple-smc':source/'dross/user/apple-smc/Cargo.toml','apple-rtkit':source/'dross/user/apple-rtkit/Cargo.toml'}
        selected={}
        for name,path in expected.items():
            assert Path(packages[name]['manifest_path']).resolve()==path.resolve(),name
            selected[name]={'package_id':packages[name]['id'],'manifest_path':str(path),'manifest_sha256':sha(path)}
        receipt['sdk_dependencies'][label]=selected
        receipt['commands'].append({'name':'metadata-'+label,'command':command,'status':0,'stdout_sha256':hashlib.sha256(result.stdout.encode()).hexdigest()})
    receipt['compiler_depinfo']={}
    def depinfo(label,path):
        first=path.read_text().split('\n\n',1)[0].replace('\\\n',' ')
        assert ': ' in first,path
        result={'depfile_sha256':sha(path),'source':{},'generated':{},'external':{}}
        for token in shlex.split(first.split(': ',1)[1]):
            dependency=Path(token)
            if not dependency.is_absolute():dependency=source/'dross'/dependency
            dependency=dependency.resolve();assert dependency.is_file(),str(dependency)
            digest=sha(dependency)
            if dependency.is_relative_to(source):
                name=str(dependency.relative_to(source));assert identities.get(name)==digest,name
                result['source'][name]=digest
            elif dependency.is_relative_to(work):
                result['generated'][str(dependency.relative_to(work))]=digest
            else:
                assert any(dependency.is_relative_to(parent) for parent in registry_roots),str(dependency)
                result['external'][str(dependency)]=digest
        assert result['source']
        receipt['compiler_depinfo'][label]=result
        return result
    common=['--offline','--locked','--target-dir',str(work/'cargo'),'--release','--target','aarch64-unknown-none']
    run('native',['cargo','build',*common,'-p','init','-p','powerd','-p','apple-smc'])
    run('requester',['cargo','build',*common,'--manifest-path',str(source/'dross/user/powerd/tools/restartcheck/Cargo.toml'),'--features','native','--bin','power-restartcheck'])
    inputs=work/'inputs';inputs.mkdir()
    parts={}
    receipt['native_elf_checks']={}
    for name in ['init','apple-smc','powerd','power-restartcheck']:
        dependencies=depinfo(name,work/'cargo/aarch64-unknown-none/release'/(name+'.d'))
        assert all(key in dependencies['source'] for key in ['dross/user/rt/src/lib.rs','dross/abi/src/lib.rs'])
        if name=='init':assert 'dross/user/init/src/routing.rs' in dependencies['source']
        raw=(work/'cargo/aarch64-unknown-none/release'/name).read_bytes();raw_check=native_elf(raw)
        data=compact(raw);compact_check=native_elf(data)
        path=inputs/name;path.write_bytes(data);parts[name]=path
        receipt['native_elf_checks'][name]={'raw':raw_check,'compact':compact_check,'all_load_bytes_preserved_by_compactor':True}
    conf=inputs/'init.conf';conf.write_text(q.CONF);parts['init.conf']=conf
    bundle=work/'restart-qualification.bundle';pack(bundle,list(parts.items()),include_entropy=False)
    receipt['kernels']={}
    for mode,features,marker,other in [('normal',[],q.NORMAL_MARKER,q.MARKER),('restart-qualification',['apple-restart-qualification'],q.MARKER,q.NORMAL_MARKER)]:
        command=['cargo','build','--offline','--locked','--target-dir',str(work/'cargo'),'--release','--config','profile.release.debug=0',
            '--target','aarch64-unknown-none-softfloat','-p','dross']+(['--features',','.join(features)] if features else [])
        run('kernel-'+mode,command,{'DROSS_A64_INIT':str(parts['init'])})
        image=work/(mode+'.Image')
        run('image-'+mode,['python3',str(source/'dross/aarch64/image.py'),str(work/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)])
        dependencies=depinfo('kernel-'+mode,work/'cargo/aarch64-unknown-none-softfloat/release/dross.d')
        assert dependencies['generated'].get('inputs/init')==sha(parts['init'])
        assert all(key in dependencies['source'] for key in ['dross/kernel/src/syscall.rs','dross/kernel/src/platform/aarch64/watchdog.rs'])
        data=image.read_bytes()
        assert marker in data and other not in data and data.count(parts['init'].read_bytes())==1
        receipt['kernels'][mode]={'features':features,'marker':marker.decode(),'sha256':sha(image),'bytes':len(data),'embedded_true_init_sha256':sha(parts['init']),'embedded_init_occurrences':1}
    receipt['kernel_feature_fingerprints']=[]
    for path in (work/'cargo/aarch64-unknown-none-softfloat/release/.fingerprint').glob('dross-*/bin-dross.json'):
        item=json.loads(path.read_text());features=json.loads(item['features'])
        assert features in [[],['apple-restart-qualification']]
        receipt['kernel_feature_fingerprints'].append({'features':features,'sha256':sha(path)})
    assert {tuple(v['features']) for v in receipt['kernel_feature_fingerprints']}=={(),('apple-restart-qualification',)}
    image=work/'restart-qualification.Image'
    positive=q.modules(bundle.read_bytes(), 'fixed-request')
    # Repack the same module bytes and packaging epoch; only init.conf differs.
    control_parts={**positive,'init.conf':q.CONTROL_CONF.encode()}
    header=bytearray(4096);header[:8]=b'DROSSRV1';struct.pack_into('<Q',header,8,len(control_parts));payload=bytearray()
    for index,(name,data) in enumerate(control_parts.items()):
        at=16+index*80;header[at:at+len(name)]=name.encode();struct.pack_into('<QQ',header,at+64,4096+len(payload),len(data))
        payload.extend(data);payload.extend(bytes(-len(payload)%4096))
    control_bundle=work/'restart-no-request-control.bundle';control_bundle.write_bytes(header+payload)
    control=q.modules(control_bundle.read_bytes(),'no-request-control')
    assert [name for name in positive if positive[name]!=control[name]]==['init.conf']
    receipt.update(image_sha256=sha(image),bundle_sha256=sha(bundle),configuration_sha256=hashlib.sha256(positive['init.conf']).hexdigest(),modules={name:hashlib.sha256(data).hexdigest() for name,data in positive.items()})
    receipt['paired_cohorts']={'same_image_sha256':sha(image),'identical_executables':{name:receipt['modules'][name] for name in ['init','apple-smc','powerd','power-restartcheck']},'identical_boot_epoch_sha256':receipt['modules']['boot-epoch'],'only_module_difference':'init.conf'}
    control_receipt=copy.deepcopy(receipt)
    control_receipt.update(cohort='no-request-control',bundle_sha256=sha(control_bundle),configuration_sha256=hashlib.sha256(control['init.conf']).hexdigest(),modules={name:hashlib.sha256(data).hexdigest() for name,data in control.items()})
    def save_control():
        for path in [work/'no-request-control.json',evidence/'control-build.json']:path.write_text(json.dumps(control_receipt,indent=2)+'\n')
    assert all(sha(source/name)==digest for name,digest in identities.items())
    save();save_control()
    q.admit(image,bundle,work/'qualification.json',0)
    q.admit(image,control_bundle,work/'no-request-control.json',0)
    receipt['passed']=True;control_receipt['passed']=True;save();save_control()
    print(work/'qualification.json');print(work/'no-request-control.json')

if __name__=='__main__':main()
