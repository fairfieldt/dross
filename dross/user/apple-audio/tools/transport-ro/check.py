#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Isolated source/CPU qualification; no hardware or production source edits."""
import argparse,hashlib,json,os,subprocess,sys,time
from pathlib import Path
HERE=Path(__file__).resolve().parent
OLD_ENABLED='fn enabled(n: FdtNode<\'_, \'_>) -> bool {\n    n.property("status")\n        .and_then(|p| p.as_str())\n        .is_none_or(|s| s == "okay" || s == "ok")\n}'
UNIXD_SHA='b98a56ec97b70ac489a55b1d978e8f40c01eecb91e400bd5d8145e221cfacf18'
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
 ap=argparse.ArgumentParser(description=__doc__)
 for n in ['repo','kernel-handoff','unixd','dtb','work','evidence']:ap.add_argument('--'+n,type=Path,required=True)
 a=ap.parse_args();repo=a.repo.resolve();work=a.work.resolve();out=a.evidence.resolve();source=HERE.parents[3]
 if work.exists()or not work.is_relative_to(repo/'target'):ap.error('--work must be NEW under this checkout target')
 if out.exists()or 'results'not in out.parts or'target'in out.parts:ap.error('--evidence must be NEW persistent results')
 handoff=json.loads(a.kernel_handoff.read_text());assert handoff['passed'];inputs={}
 for n in ['kernel.Image','init']:
  v=handoff['artifacts'][n];p=Path(v['path']).resolve();assert p.is_relative_to(repo)and'target'in p.parts and sha(p)==v['sha256']and p.stat().st_size==v['bytes'];inputs[n]=p
 unixd=a.unixd.resolve();assert unixd.is_relative_to(repo)and sha(unixd)==UNIXD_SHA and unixd.stat().st_size==735392
 owned=[p for p in HERE.rglob('*')if p.is_file()and not p.is_symlink()and'target'not in p.relative_to(HERE).parts and'__pycache__'not in p.parts]
 before={str(p):sha(p)for p in owned}
 for group in ['kernel','abi','bootinfo','acpi','acpi-runtime','pmm','user/rt']:
  for p in(repo/'dross'/group).rglob('*'):
   if p.is_file()and'target'not in p.relative_to(repo).parts and'__pycache__'not in p.parts:before[str(p)]=sha(p)
 for rel in ['dross/Cargo.toml','dross/Cargo.lock','dross/user/user.ld','dross/rv64/module.py','dross/rv64/pack.py']:before[str(repo/rel)]=sha(repo/rel)
 for p in(source/'kernel').rglob('*'):
  if p.is_file()and 'target'not in p.relative_to(source).parts:before[str(p)]=sha(p)
 before[str(a.dtb.resolve())]=sha(a.dtb);work.mkdir(parents=True);out.mkdir(parents=True);commands=[];passed=False;checks={};start=time.monotonic()
 (out/'qualified-before.json').write_text(json.dumps(before,indent=2)+'\n')
 def run(name,cmd,env=None,timeout=60,expect=0):
  actual=dict(os.environ,**(env or{}));argv=list(map(str,cmd));t=time.monotonic()
  with(out/(name+'.log')).open('w')as log:r=subprocess.run(argv,cwd=repo,env=actual,stdout=log,stderr=subprocess.STDOUT,timeout=timeout)
  commands.append({'name':name,'argv':argv,'status':r.returncode,'elapsed_seconds':time.monotonic()-t,'RUSTFLAGS':actual.get('RUSTFLAGS'),'DROSS_A64_INIT':actual.get('DROSS_A64_INIT')});(out/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
  if r.returncode!=expect:raise RuntimeError(name+' unexpected status; primary log retained')
 try:
  common=['cargo','--offline','--locked']
  run('host',['cargo','test','--offline','--locked','--manifest-path',HERE/'Cargo.toml','--target-dir',work/'cargo','--','--test-threads=1'],{'AUDIO_TRANSPORT_DTB':str(a.dtb.resolve())})
  run('export-host',['cargo','test','--offline','--locked','--manifest-path',HERE/'Cargo.toml','--features','export','--bin','apple-audio-transport-export','--target-dir',work/'cargo','--','--test-threads=1'],{'AUDIO_TRANSPORT_FILE_TEST':str(work/'export-file-test')})
  # Exactly the prior enabled() body, with all new mutations and the actual
  # resources() bridge unchanged: the malformed ADMAC status must be admitted
  # and make the grant fixture fail. No production/candidate source is edited.
  control=work/'status-control';crate=control/'dross/user/apple-audio/tools/transport-ro';kernel=control/'dross/kernel/src/platform/aarch64';kernel.mkdir(parents=True);(crate/'tests').mkdir(parents=True)
  inventory=source/'kernel/src/platform/aarch64/audio_transport_inventory.rs';text=inventory.read_text();enabled_start=text.index('fn enabled(');brace=text.index('{',enabled_start);end=brace+1;depth=1
  while depth:
   depth+=(text[end]=='{')-(text[end]=='}');end+=1
  (kernel/'audio_transport_inventory.rs').write_text(text[:enabled_start]+OLD_ENABLED+text[end:])
  (kernel/'audio_transport.rs').write_bytes((source/'kernel/src/platform/aarch64/audio_transport.rs').read_bytes())
  for name in ['audio_inventory.rs','pmgr_inventory.rs']:(kernel/name).symlink_to(source/'kernel/src/platform/aarch64'/name)
  (crate/'tests/grants.rs').write_bytes((HERE/'tests/grants.rs').read_bytes())
  (crate/'Cargo.toml').write_text('[package]\nname="audio-status-control"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\nfdt="=0.1.5"\nbootinfo={path='+json.dumps(str(source/'bootinfo'))+'}\ndross-abi={path='+json.dumps(str(source/'abi'))+'}\napple-audio-transport-ro={path='+json.dumps(str(HERE))+'}\n[[test]]\nname="grants"\npath="tests/grants.rs"\n')
  run('status-control-lock',['cargo','generate-lockfile','--offline','--manifest-path',crate/'Cargo.toml'])
  run('status-control',['cargo','test','--offline','--locked','--manifest-path',crate/'Cargo.toml','--test','grants','--target-dir',work/'cargo','--','--test-threads=1'],{'AUDIO_TRANSPORT_DTB':str(a.dtb.resolve())},expect=101)
  control_log=(out/'status-control.log').read_text()
  if 'negative case 23 admitted'not in control_log or 'test result: FAILED'not in control_log:raise RuntimeError('control did not fail at the malformed-status grant')
  flags='-C link-arg=-zmax-page-size=4096'
  run('reporter',['cargo','build','--offline','--locked','--release','--manifest-path',HERE/'Cargo.toml','--features','native','--bin','apple-audio-transport-ro','--target','aarch64-unknown-none','--target-dir',work/'cargo'],{'RUSTFLAGS':flags})
  run('fixture',['cargo','build','--offline','--locked','--release','--manifest-path',HERE/'native/Cargo.toml','--target','aarch64-unknown-none','--target-dir',work/'cargo'],{'RUSTFLAGS':flags})
  sysroot=Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip());linker=sysroot/'lib/rustlib/aarch64-apple-darwin/bin/rust-lld';assert linker.is_file()
  run('exporter',['cargo','build','--offline','--locked','--release','--manifest-path',HERE/'Cargo.toml','--features','export','--bin','apple-audio-transport-export','--target','aarch64-unknown-linux-musl','--target-dir',work/'cargo'],{'CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER':str(linker),'RUSTFLAGS':'-C link-self-contained=yes -C target-feature=+crt-static -C relocation-model=static -C link-arg=-no-pie -C link-arg=-zmax-page-size=4096'})
  # Actual new kernel module/type wiring, without applying it or booting an Apple profile.
  run('kernel-native-check',['cargo','check','--offline','--locked','--manifest-path',source/'Cargo.toml','-p','dross','--features','audit-test','--target','aarch64-unknown-none-softfloat','--target-dir',work/'cargo'],{'DROSS_A64_INIT':str(inputs['init']),'RUSTFLAGS':flags},timeout=120)
  sys.dont_write_bytecode=True;sys.path.insert(0,str(repo/'dross/rv64'));from module import compact;from pack import pack
  artifacts={}
  for n,target in [('apple-audio-transport-ro','aarch64-unknown-none'),('audio-transport-ro-cpucheck','aarch64-unknown-none'),('apple-audio-transport-export','aarch64-unknown-linux-musl')]:
   p=work/n;p.write_bytes(compact((work/'cargo'/target/'release'/n).read_bytes()));artifacts[n]={'path':str(p),'sha256':sha(p),'bytes':p.stat().st_size}
  conf=work/'init.conf';conf.write_text('channel audio-snapshot\nstart apple-audio-transport-export @audio-snapshot=snapshot\nnative-check audio-transport-ro-cpucheck 0 @audio-snapshot=snapshot %cpu=0\nreboot\n')
  bundle=work/'modules.bundle';pack(bundle,[('init',inputs['init']),('unixd',unixd),('apple-audio-transport-export',work/'apple-audio-transport-export'),('audio-transport-ro-cpucheck',work/'audio-transport-ro-cpucheck'),('init.conf',conf)],include_entropy=False)
  run('serial',['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','512M','-kernel',inputs['kernel.Image'],'-initrd',bundle,'-nographic','-monitor','none','-no-reboot','-nic','none'],timeout=45)
  text=(out/'serial.log').read_text();checks={'actual_native_ro_loads':'AUDIO TRANSPORT CPU: exact native RO loads/guards samples=1009'in text,'actual_ram_export':'audio-transport-export: private /tmp/dross-audio-transport/audio-transport.snapshot saved and read back'in text,'exact_ack':'AUDIO TRANSPORT CPU: actual hosted RAM exporter file/readback/ACK PASS'in text,'normal_exit':'audio-transport-ro-cpucheck exited with Ok(0)'in text,'clean_shutdown':'aarch64: shutdown (success)'in text,'no_panic':not any(t in text for t in ['panicked at','panic on cpu','shutdown (failure)'])};passed=all(checks.values())
  if not passed:raise RuntimeError('native RAM acceptance failed')
 finally:
  changed=[p for p,s in before.items()if sha(Path(p))!=s];result={'passed':passed and not changed,'scope':'Unapplied kernel profile/type and actual resources() stub host qualification; native A64 exact volatile/read/guard Engine over fresh ordinary RO RAM, actual permission denials and private hosted RAM file/readback/ACK. No actual Apple capsule/device/power/capture/high/IRQ/DMA authority or timing proof.','kernel_handoff_sha256':sha(a.kernel_handoff),'unixd':{'path':str(unixd),'sha256':sha(unixd)},'commands':commands,'checks':checks,'sources':before,'source_changes':changed,'artifacts':locals().get('artifacts',{}),'elapsed_seconds':time.monotonic()-start};(out/'acceptance.json').write_text(json.dumps(result,indent=2)+'\n')
 assert passed and not changed
 print('PASS isolated RO profile and native RAM/export path; no hardware')
if __name__=='__main__':main()
