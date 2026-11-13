#!/usr/bin/env python3
"""Qualify isolated client code and modeled replies; never a physical packet."""
import argparse, hashlib, importlib.util, json, os, re, shutil, struct, subprocess, sys, time
from pathlib import Path
HERE=Path(__file__).resolve().parent
ROOT=HERE.parents[4]
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def freeze():
 files={}
 for folder in [HERE,ROOT/'dross/abi',ROOT/'dross/user/rt']:
  for base,dirs,names in os.walk(folder):
   dirs[:]=[n for n in dirs if n not in ['target','__pycache__','.git']]
   for n in names:
    p=Path(base)/n;files[str(p.relative_to(ROOT))]=sha(p)
 files['dross/user/user.ld']=sha(ROOT/'dross/user/user.ld');return files
def elf(p):
 b=p.read_bytes();assert b[:6]==b'\x7fELF\x02\x01'and struct.unpack_from('<HH',b,16)==(2,183)
 at=struct.unpack_from('<Q',b,32)[0];size,count=struct.unpack_from('<HH',b,54);types=[struct.unpack_from('<I',b,at+i*size)[0]for i in range(count)]
 assert 2 not in types and 3 not in types and struct.unpack_from('<Q',b,24)[0]!=0
 return {'path':str(p),'bytes':len(b),'sha256':sha(p),'elf_type':'ET_EXEC','machine':'AArch64','PT_INTERP':False,'PT_DYNAMIC':False}
def main():
 ap=argparse.ArgumentParser(description=__doc__)
 for n in ['work','evidence','wrapper-handoff','normal-handoff','repo']:ap.add_argument('--'+n,type=Path,required=True)
 a=ap.parse_args();work=a.work.resolve();ev=a.evidence.resolve();repo=a.repo.resolve()
 assert not work.exists()and work.is_relative_to(ROOT/'target');assert not ev.exists()and'results'in ev.parts and'target'not in ev.parts
 wrapper=json.loads(a.wrapper_handoff.read_text());assert wrapper['proposal_commit']=='c8b4d01d4f2b636544ac7d34fe98f51038420339'
 payload=json.loads(Path(wrapper['source_preservation']['path']).read_text());assert sha(Path(wrapper['source_preservation']['path']))==wrapper['source_preservation']['sha256']
 frozen={x['path']:x['after_sha256']for x in payload['owned']};assert len(frozen)==29;assert all(sha(ROOT/p)==v for p,v in frozen.items())
 normal=json.loads(a.normal_handoff.read_text());assert normal['passed']and normal['head']=='365f9a444b894e7cd7fcd85b28c5b4c6e1a064ac'and not normal['source_changes_after_build']and not normal['source_changes_after_smoke']
 current_root_drift={}
 for path,wanted in normal['sources_before'].items():
  actual=sha(repo/path)
  if actual!=wanted:
   built=subprocess.check_output(['git','-C',str(repo),'show',normal['head']+':'+path]);assert hashlib.sha256(built).hexdigest()==wanted
   current_root_drift[path]={'built_sha256':wanted,'current_sha256':actual,'used_by_cpu_fixture':False}

 inputs={}
 for n in ['kernel.Image','init']:
  r=normal['artifacts'][n];p=Path(r['path']);assert p.is_relative_to(repo/'target')and sha(p)==r['sha256']and p.stat().st_size==r['bytes'];inputs[n]=p
 tools={n:repo/'dross/rv64'/n for n in ['module.py','pack.py']};before=freeze();external={str(p):sha(p)for p in list(inputs.values())+list(tools.values())+[a.wrapper_handoff,a.normal_handoff]};work.mkdir(parents=True);ev.mkdir(parents=True);records=[];controls=[];artifacts={};passed=False;checks={};begin=time.monotonic()
 def run(name,cmd,expect=0,marker=None,flags=None):
  env=dict(os.environ);t=time.monotonic()
  if flags is not None:env['RUSTFLAGS']=flags
  log=ev/(name+'.log')
  with log.open('w')as f:r=subprocess.run(list(map(str,cmd)),cwd=ROOT/'dross',env=env,stdout=f,stderr=subprocess.STDOUT,timeout=50 if name=='serial' else 120)
  records.append({'name':name,'argv':list(map(str,cmd)),'cwd':str(ROOT/'dross'),'status':r.returncode,'expected':expect,'RUSTFLAGS':flags,'seconds':time.monotonic()-t,'log_sha256':sha(log)})
  (ev/'commands.json').write_text(json.dumps(records,indent=2)+'\n')
  assert r.returncode==expect and(marker is None or marker in log.read_text()),name
 try:
  # Bind literal metadata to the actual fixed wrapper payload, not a new role.
  kernel=(ROOT/'dross/kernel/src/platform/aarch64/sio_admac_deny/bootstrap.rs').read_text();client=(HERE/'src/lib.rs').read_text()
  def literal(text):return json.loads(re.search(r'b("chip 33042\\n.*?@deny\\n")',text).group(1))
  assert literal(kernel)==literal(client)
  run('host',['cargo','test','--offline','--locked','--manifest-path',HERE/'Cargo.toml','--target-dir',work/'host','--','--test-threads=1'],marker='10 passed; 0 failed')
  original=(HERE/'src/lib.rs').read_text()
  for name,old,new,test in [
   ('omit-error-mask','        || v[16] != 0\n','','model::tests::every_inherited_error_mask_bit_is_refused_by_independent_probe'),
   ('omit-audit','audit(&s.before, &s.observed)?;','let _ = audit(&s.before, &s.observed);','model::tests::every_other_word_and_all_three_expected_changes_are_audited_independently'),
   ('omit-deadline','if self.deadline_ns != 0 && now >= self.deadline_ns {','if false && self.deadline_ns != 0 && now >= self.deadline_ns {','model::tests::each_late_118_reply_keeps_claim_and_raw_reply_but_never_readies'),
   ('omit-reuse','if self.used {','if false && self.used {','model::tests::failed_operations_preserve_custody_and_never_retry_or_close')]:
   assert original.count(old)==1;control=work/'controls'/name;(control/'src/model').mkdir(parents=True);(control/'src/lib.rs').write_text(original.replace(old,new));shutil.copy2(HERE/'src/model.rs',control/'src/model.rs');shutil.copy2(HERE/'src/model/tests.rs',control/'src/model/tests.rs');(control/'Cargo.toml').write_text('[package]\nname="sio-probe-control"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\ndross-abi={path='+json.dumps(str(ROOT/'dross/abi'))+'}\n[features]\nnative=[]\ncpu-model=[]\n')
   controls.append({'name':name,'test':test,'sources':{str(p.relative_to(work)):sha(p)for p in control.rglob('*')if p.is_file()}})
   run(name,['cargo','test','--offline','--manifest-path',control/'Cargo.toml','--target-dir',work/'control-cargo',test,'--','--exact','--test-threads=1'],expect=101,marker='test result: FAILED. 0 passed; 1 failed')
  flags='-C link-arg=-zmax-page-size=4096';target='aarch64-unknown-none'
  run('build-native',['cargo','build','--offline','--locked','--release','--manifest-path',HERE/'Cargo.toml','--features','native','--bin','apple-sio-admac-deny-probe','--target',target,'--target-dir',work/'cargo'],flags=flags)
  native=work/'cargo'/target/'release/apple-sio-admac-deny-probe';artifacts['native_elf']=elf(native)
  run('build-cpu',['cargo','build','--offline','--locked','--release','--manifest-path',HERE/'cpu/Cargo.toml','--target',target,'--target-dir',work/'cargo'],flags=flags)
  cpu=work/'cargo'/target/'release/sio-deny-probe-cpu-only';artifacts['cpu_elf']=elf(cpu)
  for name,p in [('apple-sio-admac-deny-probe',native),('sio-deny-probe-cpu-only',cpu)]:run('compact-'+name,[sys.executable,'-B',tools['module.py'],p,work/name]);artifacts[name]={'path':str(work/name),'bytes':(work/name).stat().st_size,'sha256':sha(work/name)}
  conf=work/'init.conf';conf.write_text('native-check sio-deny-probe-cpu-only 0 %cpu=0\nreboot\n');bundle=work/'modules.bundle'
  # No physical probe/descriptor/PMGR/GPIO/IRQ/DMA grant appears in this packet.
  run('pack-cpu',[sys.executable,'-B',tools['pack.py'],bundle,'init='+str(inputs['init']),'sio-deny-probe-cpu-only='+str(work/'sio-deny-probe-cpu-only'),'init.conf='+str(conf)])
  run('serial',['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','512M','-kernel',inputs['kernel.Image'],'-initrd',bundle,'-nographic','-monitor','none','-no-reboot','-nic','none'])
  log=(ev/'serial.log').read_text();checks={'actual_kernel_failures':'real SVC118 CLAIM/ADVANCE/QUERY BadSyscall on normal365/build9; no SID2 grant'in log,'modeled_separate':'same client modeled118 success, late replies and sticky failure custody PASS; modeled only'in log,'normal_exit':'sio-deny-probe-cpu-only exited with Ok(0)'in log,'shutdown':'aarch64: shutdown (success)'in log,'no_panic':not any(x in log for x in ['panicked at','panic on cpu','shutdown (failure)']),'no_physical_probe_in_packet':'apple-sio-admac-deny-probe'not in conf.read_text()}
  assert all(checks.values());assert freeze()==before;assert all(sha(ROOT/p)==v for p,v in frozen.items());assert all(sha(Path(p))==v for p,v in external.items());passed=True
 finally:
  (ev/'sources.json').write_text(json.dumps(before,indent=2)+'\n')
  (ev/'acceptance.json').write_text(json.dumps({'passed':passed,'scope':'new client only;9 host tests,3 assertion-rejected controls,A64 static physical ELF and separate4CPU fixture on existing normal365/kernel9. Actual118 calls fail BadSyscall; all successful118 replies explicitly modeled. No actual SID2 resource/denied-state/physical/power/high admission','frozen_wrapper29':frozen,'sources_sha256':sha(ev/'sources.json'),'source_changes':[p for p,v in before.items()if sha(ROOT/p)!=v],'external':external,'historical_normal_source_current_drift':current_root_drift,'artifacts':artifacts,'checks':checks,'controls':controls,'commands':records,'seconds':time.monotonic()-begin},indent=2)+'\n')
 print(json.dumps({'passed':passed,'evidence':str(ev)}))
if __name__=='__main__':main()
