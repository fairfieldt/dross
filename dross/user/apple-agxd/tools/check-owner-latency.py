#!/usr/bin/env python3
"""CPU/source and A64 static checks for the private owner trace; no guest/hardware."""
import argparse,json,os,subprocess,hashlib
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
def main():
 p=argparse.ArgumentParser();p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);p.add_argument('--branch',required=True);a=p.parse_args()
 assert Path.cwd().resolve()==ROOT and subprocess.check_output(['git','branch','--show-current'],text=True).strip()==a.branch
 w=a.work.resolve();e=a.evidence.resolve();assert w.is_relative_to(ROOT/'target') and not w.exists();w.mkdir(parents=True);e.mkdir(parents=True,exist_ok=False)
 crate=ROOT/'dross/user/apple-agxd';h=w/'harness';(h/'src').mkdir(parents=True)
 (h/'Cargo.toml').write_text(f'''[workspace]
[package]
name="owner-latency-cpu"
version="0.1.0"
edition="2024"
[features]
private-owner-latency=[]
[dependencies]
dross-abi={{path="{ROOT}/dross/abi"}}
dross-rt={{path="{ROOT}/dross/user/rt",default-features=false}}
apple-agx-service={{path="{ROOT}/dross/user/apple-agx-service"}}
sha2={{version="0.10",default-features=false}}
''')
 (h/'src/lib.rs').write_text('#![cfg_attr(not(test),no_std)]\n#![allow(dead_code)]\nextern crate alloc;\n'+''.join(f'#[path="{crate}/src/{name}.rs"]\nmod {name};\n'for name in ['rpc','service','broker','owner_latency']))
 commands=[]
 for name,cmd in [('host',['cargo','test','--offline','--manifest-path',str(h/'Cargo.toml'),'--features','private-owner-latency','--target-dir',str(w/'cargo'),'--','--test-threads=1','--skip','diagnostic_preserves_next_pass_dispatch_and_correlates_the_reply']),('integration',['cargo','test','--offline','--locked','--manifest-path',str(h/'Cargo.toml'),'--features','private-owner-latency','--target-dir',str(w/'cargo'),'--','--exact','broker::tests::diagnostic_preserves_next_pass_dispatch_and_correlates_the_reply','--test-threads=1']),('off',['cargo','check','--offline','--locked','--manifest-path',str(h/'Cargo.toml'),'--target-dir',str(w/'cargo')]),('a64',['cargo','check','--offline','--locked','--manifest-path',str(h/'Cargo.toml'),'--features','private-owner-latency','--target','aarch64-unknown-none','--lib','--target-dir',str(w/'cargo')])]:
  with (e/(name+'.log')).open('w')as f:r=subprocess.run(cmd,cwd=ROOT,stdout=f,stderr=subprocess.STDOUT)
  commands.append({'label':name,'argv':cmd,'status':r.returncode});(e/'commands.json').write_text(json.dumps(commands,indent=2)+'\n');assert r.returncode==0,name
 print('Actual service/broker+bounded observer CPU and A64 checks passed')
if __name__=='__main__':main()
