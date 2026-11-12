#!/usr/bin/env python3
"""Build an immutable-source, exact-minimal J413 restart qualification candidate. No hardware action."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tarfile

REPO = Path(__file__).resolve().parents[3]

def sha(path): return hashlib.sha256(Path(path).read_bytes()).hexdigest()
def module(name, path):
    spec=importlib.util.spec_from_file_location(name,path); result=importlib.util.module_from_spec(spec);spec.loader.exec_module(result);return result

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
    receipt={'purpose':q.PURPOSE,'source_commit':commit,'source_projection_verified':True,'sources':identities,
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
    common=['--offline','--locked','--target-dir',str(work/'cargo'),'--release','--target','aarch64-unknown-none']
    run('native',['cargo','build',*common,'-p','init','-p','powerd','-p','apple-smc'])
    run('requester',['cargo','build',*common,'--manifest-path',str(source/'dross/user/powerd/tools/restartcheck/Cargo.toml'),'--features','native','--bin','power-restartcheck'])
    inputs=work/'inputs';inputs.mkdir()
    parts={}
    for name in ['init','apple-smc','powerd','power-restartcheck']:
        path=inputs/name;path.write_bytes(compact((work/'cargo/aarch64-unknown-none/release'/name).read_bytes()));parts[name]=path
    conf=inputs/'init.conf';conf.write_text(q.CONF);parts['init.conf']=conf
    bundle=work/'restart-qualification.bundle';pack(bundle,list(parts.items()),include_entropy=False)
    run('kernel',['cargo','build','--offline','--locked','--target-dir',str(work/'cargo'),'--release','--config','profile.release.debug=0',
        '--target','aarch64-unknown-none-softfloat','-p','dross','--features','apple-restart-qualification'],{'DROSS_A64_INIT':str(parts['init'])})
    image=work/'restart-qualification.Image'
    run('image',['python3',str(source/'dross/aarch64/image.py'),str(work/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)])
    assert q.MARKER in image.read_bytes()
    receipt.update(image_sha256=sha(image),bundle_sha256=sha(bundle),modules={name:hashlib.sha256(data).hexdigest() for name,data in q.modules(bundle.read_bytes()).items()})
    assert all(sha(source/name)==digest for name,digest in identities.items())
    save();q.admit(image,bundle,work/'qualification.json',0)
    receipt['passed']=True;save();print(work/'qualification.json')

if __name__=='__main__':main()
