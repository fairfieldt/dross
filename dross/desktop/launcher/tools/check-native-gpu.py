#!/usr/bin/env python3
"""CPU-only launch routing and native AArch64 application closure gates."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--work',type=Path,required=True)
p.add_argument('--evidence',type=Path,required=True)
a=p.parse_args()
root=Path(__file__).resolve().parents[4]
work=a.work.resolve();evidence=a.evidence.resolve()
if not work.is_relative_to(root/'target'):p.error('--work must be under this checkout target/')
work.mkdir(parents=True,exist_ok=True);evidence.mkdir(parents=True,exist_ok=False)
paths=[
 'dross/desktop/launcher/src/lib.rs','dross/desktop/launcher/src/routing.rs',
 'dross/desktop/launcher/src/bin/oscar-launcher.rs','dross/desktop/launcher/tests/routing.rs',
 'dross/desktop/launcher/tests/spawn.rs','dross/desktop/native/src/session_spawn_native.rs',
 'dross/desktop/native/src/session_spawn.rs','dross/desktop/tools/app_catalog.py',
 'dross/desktop/tools/test_native_gpu_catalog.py','dross/user/rt/src/bootstrap.rs',
 'dross/user/rt/src/protocol/gpu.rs','dross/desktop/Cargo.lock',
 'dross/desktop/launcher/tools/check-native-gpu.py',
]
manifest={'head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),
 'sources':{path:sha(root/path)for path in paths},'commands':[],
 'hardware_operations':0,'renderer_launches':0,'shared_sdk_preparations':0,
 'rustc':subprocess.check_output(['rustc','-vV'],text=True),
 'native_shared_adapter_consumers':['oscar-launcher']}


def run(name,command,environment=None):
    environment=environment or {}
    with (evidence/(name+'.log')).open('w')as log:
        result=subprocess.run(command,cwd=root,env={**os.environ,'PYTHONDONTWRITEBYTECODE':'1',**environment},
                              stdout=log,stderr=subprocess.STDOUT)
    manifest['commands'].append({'name':name,'command':list(map(str,command)),
                                'environment':environment,'returncode':result.returncode})
    (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    print(name,result.returncode,flush=True)
    if result.returncode:
        print((evidence/(name+'.log')).read_text()[-16000:],flush=True)
        raise SystemExit(result.returncode)


desktop=['--locked','--offline','--manifest-path',str(root/'dross/desktop/Cargo.toml')]
run('host-launcher',['cargo','test',*desktop,'--target-dir',str(work/'host'),'-p','oscar-launcher'])
run('catalogs',['python3',str(root/'dross/desktop/tools/test_native_gpu_catalog.py')])
run('rt-connect',['cargo','test','--locked','--offline','--manifest-path',str(root/'dross/Cargo.toml'),
                  '--target-dir',str(work/'rt-host'),'-p','dross-rt','--no-default-features','--lib','protocol::gpu::tests'])
run('aarch64-launcher',['cargo','build',*desktop,'--release','--target-dir',str(work/'native'),
                      '--target','aarch64-unknown-none','-p','oscar-launcher','--features','native',
                      '--bin','oscar-launcher','-j','4'],{'RUSTFLAGS':'-C link-arg=-zmax-page-size=4096'})
for arch,target in [('x86','x86_64-unknown-none'),('rv','riscv64gc-unknown-none-elf')]:
    run(arch+'-routes',['cargo','check',*desktop,'--target-dir',str(work/'cross'),'--target',target,
                       '-p','oscar-launcher','--features','oscar-launcher/native','--bins','-j','4'])
run('scoped-diff',['git','diff','--check','--',*paths])
manifest['sources_after']={path:sha(root/path)for path in paths}
manifest['changed_sources']=[path for path,before in manifest['sources'].items()if manifest['sources_after'][path]!=before]
path=work/'native/aarch64-unknown-none/release/oscar-launcher'
manifest['binaries']={'oscar-launcher':{'path':str(path),'sha256':sha(path),'bytes':path.stat().st_size}}
manifest['passed']=not manifest['changed_sources']
(evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
print(json.dumps({'passed':manifest['passed'],'hardware_operations':0,'renderer_launches':0}),flush=True)
raise SystemExit(0 if manifest['passed']else 1)
