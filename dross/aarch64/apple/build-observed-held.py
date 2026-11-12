#!/usr/bin/env python3
"""Build one immutable-source normal J413 observed-held packet. No hardware action."""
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
    p.add_argument('--data',type=Path,required=True)
    p.add_argument('--netstack-upstream',type=Path,required=True)
    p.add_argument('--work',type=Path,required=True)
    p.add_argument('--evidence',type=Path,required=True)
    a=p.parse_args();work=a.work.resolve();evidence=a.evidence.resolve()
    if not work.is_relative_to(REPO/'target') or work.exists():p.error('work must be a new directory under this checkout target/')
    if 'results' not in evidence.parts or 'target' in evidence.parts or evidence.exists():p.error('evidence must be new under primary results/')
    commit=subprocess.check_output(['git','rev-parse','--verify',a.source_commit+'^{commit}'],cwd=REPO,text=True).strip()
    assert not any(os.environ.get(n)for n in ['RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','DROSS_A64_INIT','DROSS_BUILD_SHA']), 'unbound build environment'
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
    q=module('held_identity',source/'dross/aarch64/apple/held_observation.py')
    compact=module('restart_compact',source/'dross/rv64/module.py').compact
    pack=module('restart_pack',source/'dross/rv64/pack.py').pack
    executable_names=list(q.ELFS);requester='power-terminalcheck'
    receipt={'cohort':'agx-observed-held','purpose':q.PURPOSE,'source_commit':commit,'source_projection_verified':True,'sources':identities,
             'kernel_features':[],'cpu_fixture':False,'hardware_actions':0,'actuator':'absent',
             'root_physical_admission_required':True,'external_watchdog_seconds':60,'runtime_seconds':0,
             'startup_allowance_seconds':5,'request_deadline_ns':2_000_000_000,
             'known_process_inventory':list(q.KNOWN),'global_process_census':False,'capture_transport':'existing-kmsg-gzip-v1',
             'loader_sources':{name:sha(source/'dross'/name)for name in q.LOADERS},'commands':[]}
    import shutil
    base_data=a.data.resolve();upstream=a.netstack_upstream.resolve()
    assert base_data.is_relative_to(REPO/'target') and upstream.is_relative_to(REPO/'target')
    owned_upstream=source/'dross/netstack3/target/upstream'
    assert not any(p.is_symlink()for p in upstream.rglob('*'))
    donor={str(p.relative_to(upstream)):sha(p)for p in upstream.rglob('*')if p.is_file()}
    shutil.copytree(upstream,owned_upstream)
    assert donor=={str(p.relative_to(owned_upstream)):sha(p)for p in owned_upstream.rglob('*')if p.is_file()}
    receipt['pinned_netstack_upstream']={'pin':'650b15d5ea9cfe67faf22ea68cb40e8bc3293303','files':donor}
    def save():
        for path in [work/'held-observation.json',evidence/'build.json']:path.write_text(json.dumps(receipt,indent=2)+'\n')
    def run(name,command,env=None,cwd=None):
        with (evidence/(name+'.log')).open('w') as out:
            status=subprocess.run(command,cwd=cwd or source/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT).returncode
        receipt['commands'].append({'name':name,'command':command,'env':env or {},'status':status});save()
        if status:raise RuntimeError(name+' failed; see evidence')
    run('netstack-prepare',['python3','prepare.py','--offline'],cwd=source/'dross/netstack3')
    receipt['toolchain']={name:subprocess.check_output([name,'version'if name=='zig'else'--version'],text=True).strip() for name in ['cargo','rustc','zig']}
    receipt['toolchain']['netstack-rustc']=subprocess.check_output(['rustc','+nightly-2026-11-01','--version'],text=True).strip()
    receipt['sdk_dependencies']={}
    registry_roots=set()
    for label,manifest in [('workspace',source/'dross/Cargo.toml'),('requester',source/'dross/user/powerd/tools/restartcheck/Cargo.toml'),('netstack',source/'dross/netstack3/Cargo.toml')]:
        command=['cargo']+(['+nightly-2026-11-01']if label=='netstack'else[])+['metadata','--offline','--locked','--format-version','1','--manifest-path',str(manifest)]
        result=subprocess.run(command,cwd=source/'dross',stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        if result.returncode:raise RuntimeError(result.stderr)
        metadata=json.loads(result.stdout)
        registry_roots.update(Path(item['manifest_path']).resolve().parent for item in metadata['packages'] if item['source'] is not None)
        packages={item['name']:item for item in metadata['packages'] if item['source'] is None}
        expected={'dross-rt':source/'dross/user/rt/Cargo.toml','dross-abi':source/'dross/abi/Cargo.toml','powerd':source/'dross/user/powerd/Cargo.toml','apple-smc':source/'dross/user/apple-smc/Cargo.toml','apple-rtkit':source/'dross/user/apple-rtkit/Cargo.toml'}
        selected={}
        for name,path in expected.items():
            if label=='netstack' and name not in ['dross-rt','dross-abi']:continue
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
            dependency=dependency.resolve()
            if dependency.is_dir():
                assert dependency.is_relative_to(source),str(dependency)
                for item in dependency.rglob('*'):
                    assert not item.is_symlink()
                    if item.is_file():
                        name=str(item.relative_to(source));digest=sha(item)
                        assert identities.get(name)==digest,name
                        result['source'][name]=digest
                continue
            assert dependency.is_file(),str(dependency)
            digest=sha(dependency)
            if dependency.is_relative_to(source):
                name=str(dependency.relative_to(source))
                if name.startswith('dross/netstack3/target/'):
                    result['generated'][name]=digest
                else:
                    assert identities.get(name)==digest,name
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
    run('native',['cargo','build',*common,'-p','init','-p','powerd','-p','apple-smc','-p','apple-agxd','-p','apple-usbd','-p','apple-mtp','-p','apple-watchdog','-p','fsd','-p','dross-unixd','-p','dross-serviced'])
    run('netstack',['cargo','+nightly-2026-11-01','build',*common,'-p','oscar-netd','--bin','unix-netd'],cwd=source/'dross/netstack3')
    run('requester',['cargo','build',*common,'--manifest-path',str(source/'dross/user/powerd/tools/restartcheck/Cargo.toml'),'--features','native','--bin',requester])
    inputs=work/'inputs';inputs.mkdir()
    parts={}
    receipt['native_elf_checks']={}
    for name in executable_names:
        dependencies=depinfo(name,work/'cargo/aarch64-unknown-none/release'/(name+'.d'))
        assert all(key in dependencies['source'] for key in ['dross/user/rt/src/lib.rs','dross/abi/src/lib.rs'])
        if name=='init':assert 'dross/user/init/src/routing.rs' in dependencies['source']
        if name=='apple-agxd':assert all(path in dependencies['source'] for path in ['dross/user/apple-agxd/src/owner_service.rs','dross/user/apple-agxd/src/terminal_owner.rs','dross/user/apple-agxd/src/broker.rs'])
        raw=(work/'cargo/aarch64-unknown-none/release'/name).read_bytes();raw_check=native_elf(raw)
        data=compact(raw);compact_check=native_elf(data)
        path=inputs/name;path.write_bytes(data);parts[name]=path
        receipt['native_elf_checks'][name]={'raw':raw_check,'compact':compact_check,'all_load_bytes_preserved_by_compactor':True}
    for name,digest in q.DATA.items():
        assert sha(base_data/name)==digest
        path=inputs/name;shutil.copyfile(base_data/name,path);assert sha(path)==digest;parts[name]=path
    conf=inputs/'init.conf';conf.write_text(q.CONF);parts['init.conf']=conf
    bundle=work/'desktop.bundle';pack(bundle,list(parts.items()),include_entropy=False)
    receipt['kernels']={}
    for mode,features,marker,other in [('normal',[],q.NORMAL,q.FORBIDDEN[0])]:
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
    assert {tuple(v['features'])for v in receipt['kernel_feature_fingerprints']}=={()}
    image=work/'normal.Image';image.rename(work/'kernel.Image');image=work/'kernel.Image'
    checked=q.modules(bundle.read_bytes())
    receipt.update(image_sha256=sha(image),bundle_sha256=sha(bundle),configuration_sha256=sha(conf),modules={name:hashlib.sha256(b).hexdigest()for name,b in checked.items()})
    (work/'init.conf').write_bytes(conf.read_bytes())
    assert all(sha(source/name)==digest for name,digest in identities.items())
    receipt['passed']=True;save();q.admit(image,bundle,work/'held-observation.json',0)
    print(work/'held-observation.json')

if __name__=='__main__':main()
