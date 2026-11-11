#!/usr/bin/env python3
"""Build/boot the actual Pages close/exit/credit workload on QEMU RAM only."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
ROOT=Path(__file__).resolve().parents[4]
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def validated_work(root,work):
 root=root.resolve();work=work.resolve();target=root/'target'
 if work.exists()or work==target or not work.is_relative_to(target):
  raise ValueError('work must be NEW strictly below this source ROOT/target')
 return work,work/'cargo'
def frozen_sources(root):
 root=root.resolve();files=set()
 groups=['kernel','abi','bootinfo','pmm','acpi','acpi-runtime','user/deck-power','user/rt','user/init']
 for group in groups:
  base=root/'dross'/group
  for name in ['Cargo.toml','build.rs']:
   f=base/name
   if name=='Cargo.toml'and not f.is_file():raise ValueError('missing source manifest: '+str(f))
   if f.is_file():files.add(f)
  directory=base/'src'
  if not directory.is_dir():raise ValueError('missing source group: '+str(directory))
  if not directory.resolve().is_relative_to(root):raise ValueError('source group leaves ROOT')
  files.update(f for f in directory.rglob('*')if f.is_file()and not any(x in {'target','__pycache__'}for x in f.relative_to(directory).parts))
 explicit=['dross/Cargo.toml','dross/Cargo.lock','dross/.cargo/config.toml','dross/kernel/aarch64.ld','dross/kernel/rv64.ld','dross/kernel/link.ld','dross/aarch64/image.py','dross/rv64/pack.py','dross/rv64/module.py','dross/user/user.ld']
 native=root/'dross/kernel/tools/memory-retirement-check/native'
 for name in ['Cargo.toml','Cargo.lock','build.rs']:
  f=native/name
  if not f.is_file():raise ValueError('missing fixture input: '+str(f))
  files.add(f)
 files.update(f for f in(native/'src').rglob('*')if f.is_file())
 for name in explicit:
  f=root/name
  if not f.is_file():raise ValueError('missing build input: '+str(f))
  files.add(f)
 result={}
 for f in sorted(files):
  if not f.resolve().is_relative_to(root):raise ValueError('source input leaves ROOT: '+str(f))
  result[str(f.relative_to(root))]=sha(f)
 return result
def main():
 p=argparse.ArgumentParser(description=__doc__)
 p.add_argument('--work',type=Path,required=True);p.add_argument('--out',type=Path,required=True)
 a=p.parse_args();out=a.out.resolve()
 try:work,cargo=validated_work(ROOT,a.work)
 except ValueError as e:p.error(str(e))
 if out.exists()or'results'not in out.parts or'target'in out.parts:p.error('out must be NEW primary results')
 work.mkdir(parents=True);out.mkdir(parents=True);records=[];passed=False
 env=dict(os.environ,RUSTFLAGS='-C link-arg=-zmax-page-size=4096')
 def run(name,argv,timeout=60):
  start=time.monotonic()
  with(out/(name+'.log')).open('wb')as log:r=subprocess.run(list(map(str,argv)),cwd=ROOT/'dross',env=env,stdout=log,stderr=subprocess.STDOUT,timeout=timeout)
  records.append({'name':name,'argv':list(map(str,argv)),'cwd':str(ROOT/'dross'),'status':r.returncode,'seconds':time.monotonic()-start})
  if r.returncode:raise RuntimeError(name+' failed: '+(out/(name+'.log')).read_text()[-5000:])
 inputs={};tool_sha=sha(Path(__file__))
 try:
  run('resolve-client',['cargo','generate-lockfile','--offline','--manifest-path',Path(__file__).parent/'native/Cargo.toml'])
  inputs=frozen_sources(ROOT)
  (out/'sources-before.json').write_text(json.dumps(inputs,indent=2)+'\n')
  run('build-init',['cargo','build','--offline','--locked','--release','-p','init','--target','aarch64-unknown-none','--target-dir',cargo])
  run('compact-init',['python3',ROOT/'dross/rv64/module.py',cargo/'aarch64-unknown-none/release/init',work/'init'])
  run('build-client',['cargo','build','--offline','--locked','--release','--manifest-path',Path(__file__).parent/'native/Cargo.toml','--target','aarch64-unknown-none','--target-dir',cargo])
  run('compact-client',['python3',ROOT/'dross/rv64/module.py',cargo/'aarch64-unknown-none/release/memory-retirement-cpucheck',work/'memory-retirement-cpucheck'])
  env['DROSS_A64_INIT']=str(work/'init')
  run('check-native',['cargo','check','--offline','--locked','--release','-p','dross','--target','aarch64-unknown-none-softfloat','--target-dir',cargo])
  run('build-kernel',['cargo','build','--offline','--locked','--release','-p','dross','--features','audit-test,memory-retirement-fixture','--target','aarch64-unknown-none-softfloat','--target-dir',cargo])
  run('kernel-image',['python3',ROOT/'dross/aarch64/image.py',cargo/'aarch64-unknown-none-softfloat/release/dross',work/'kernel.Image'])
  conf=work/'init.conf';conf.write_text('native-check memory-retirement-cpucheck 0 @hardware/audio-cutoff-fixture=audio @hardware/memory-retirement-fixture=retirement @module/memory-retirement-cpucheck=image %cpu=0\nreboot\n')
  run('pack',['python3',ROOT/'dross/rv64/pack.py',work/'modules.bundle','init='+str(work/'init'),'memory-retirement-cpucheck='+str(work/'memory-retirement-cpucheck'),'init.conf='+str(conf)])
  run('serial',['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','2G','-kernel',work/'kernel.Image','-initrd',work/'modules.bundle','-nographic','-monitor','none','-no-reboot','-nic','none'])
  log=(out/'serial.log').read_text();checks={
   'boot_audits':'memory: ancestor budget reservation and rollback passed'in log,
   'idle_progress':'MEMRET IDLE:'in log and'progress=true'in log,
   'close_credit_recovery':'MEMRET CLOSE_RECOVERY:'in log and'exact_credit=0 sentinel=OK'in log,
   'exit_credit_recovery':'MEMRET EXIT_RECOVERY:'in log,
   'overlap_and_custody':'MEMRET: finite-watermark close/last-map/process-exit and immediate credit recovery PASS'in log,
   'clean_exit':'memory-retirement-cpucheck exited with Ok(0)'in log,
   'clean_shutdown':'aarch64: shutdown (success)'in log,
   'no_panic':not any(x in log for x in ['panicked at','panic on cpu','shutdown (failure)'])}
  passed=all(checks.values())
 finally:
  changed=[f for f,h in inputs.items()if sha(ROOT/f)!=h]
  artifacts={f.name:{'sha256':sha(f),'bytes':f.stat().st_size}for f in work.glob('*')if f.is_file()}
  result={'scope':'Actual kernel SVC close, last-map/process exit, account credits and immediate replacement allocation under RAM low-only100ms cutoff. Retained mapped sentinel read on3 other CPUs. No physical MMIO/high/codec/IRQ bound admission.','commands':records,'source_changes':changed,'checks':locals().get('checks',{}),'passed':passed and not changed and sha(Path(__file__))==tool_sha,'artifacts':artifacts,'tool_sha256':tool_sha,'tool_source_changed':sha(Path(__file__))!=tool_sha,'cache_scope':'fresh work/cargo below ROOT/target; no implicit shared parent cache','frozen_groups':'kernel/ABI/bootinfo/PMM/ACPI/deck-power/RT/init sources, explicit manifests/link/build tools and native fixture only'}
  (out/'result.json').write_text(json.dumps(result,indent=2)+'\n')
 if not result['passed']:raise RuntimeError('CPU acceptance or source-identity check failed; see result.json')
if __name__=='__main__':main()
