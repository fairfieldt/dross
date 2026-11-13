#!/usr/bin/env python3
"""Bounded actual-source/CPU qualification. No network or physical device access."""
import argparse, hashlib, json, os, shlex, subprocess, time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
DTB_SHA='b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577'
LINUX_SHA='cf88b2f11458f30723e8b7d9f5a0cc5fba3bfa4a2fe4d4720986702e384c23e1'
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def freeze():
 result={}
 for base,dirs,files in os.walk(ROOT):
  dirs[:]=[d for d in dirs if d not in ['target','__pycache__','.git']]
  for name in sorted(files):
   p=Path(base)/name;result[str(p.relative_to(ROOT))]=sha(p)
 return result
def body(text,name):
 start=text.rindex('fn '+name+'(');brace=text.index('{',start);end=brace+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return start,brace,end
def main():
 ap=argparse.ArgumentParser(description=__doc__)
 for n in ['work','evidence','dtb','linux-dart']:ap.add_argument('--'+n,type=Path,required=True)
 a=ap.parse_args();work=a.work.resolve();evidence=a.evidence.resolve()
 if work.exists()or not work.is_relative_to(ROOT/'target'):ap.error('work must be NEW within this projection target/')
 if evidence.exists()or'results'not in evidence.parts or'target'in evidence.parts:ap.error('evidence must be NEW persistent results/')
 assert sha(a.dtb)==DTB_SHA and sha(a.linux_dart)==LINUX_SHA
 before=freeze();inputs={str(p.resolve()):sha(p)for p in[a.dtb,a.linux_dart]};work.mkdir(parents=True);evidence.mkdir(parents=True);records=[];passed=False;begin=time.monotonic();controls=[]
 here=Path(__file__).resolve().parent;module=ROOT/'dross/kernel/src/platform/aarch64/sio_admac_deny'
 def run(name,cmd,env=None,expect=0,marker=None):
  t=time.monotonic();path=evidence/(name+'.log');env=dict(os.environ,**(env or{}))
  with path.open('w')as log:r=subprocess.run(list(map(str,cmd)),cwd=ROOT/'dross',env=env,stdout=log,stderr=subprocess.STDOUT,timeout=180)
  record={'name':name,'argv':list(map(str,cmd)),'cwd':str(ROOT/'dross'),'returncode':r.returncode,'expected':expect,'seconds':time.monotonic()-t,'log_sha256':sha(path),'env':{k:v for k,v in env.items()if k in['SIO_DENY_DTB','SIO_DENY_CONTROL_SOURCE','SIO_DENY_BOOTSTRAP_SOURCE','SIO_DENY_GROUP_SOURCE','DROSS_A64_INIT','DROSS_RV_INIT']}}
  records.append(record);(evidence/'commands.json').write_text(json.dumps(records,indent=2)+'\n')
  assert r.returncode==expect and(marker is None or marker in path.read_text()),name
 def core_test(name,text,test,marker):
  directory=work/'controls'/name;directory.mkdir(parents=True);p=directory/'core.rs';p.write_text(text)
  tests=(here/'deny.rs').read_text().replace('"../../src/platform/aarch64/sio_admac_deny/core.rs"','"core.rs"');(directory/'tests.rs').write_text(tests)
  controls.append({'name':name,'sources':{str(p.relative_to(work)):sha(p),str((directory/'tests.rs').relative_to(work)):sha(directory/'tests.rs')}})
  run(name+'-build',['rustc','--edition=2024','--test',directory/'tests.rs','-o',directory/'tests'])
  run(name+'-rejected',[directory/'tests','--test-threads=1','--exact',test],expect=101,marker=marker)
 def wrapper_test(name,file,old,new,test):
  directory=work/'controls'/name;directory.mkdir(parents=True)
  for n in ['core.rs','control.rs','admission.rs','native.rs']:(directory/n).write_bytes((module/n).read_bytes())
  p=directory/file;text=p.read_text();assert text.count(old)==1,(name,text.count(old));p.write_text(text.replace(old,new))
  controls.append({'name':name,'sources':{str(p.relative_to(work)):sha(p)for p in directory.iterdir()}})
  run(name+'-rejected',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo',test,'--','--exact','--test-threads=1'],env={'SIO_DENY_CONTROL_SOURCE':str(directory),'SIO_DENY_DTB':str(a.dtb.resolve())},expect=101,marker='test result: FAILED. 0 passed; 1 failed')
 try:
  run('core-build',['rustc','--edition=2024','--test',here/'deny.rs','-o',work/'core-tests'])
  run('core-tests',[work/'core-tests','--test-threads=1'],marker='18 passed; 0 failed')
  run('wrappers',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','--','--test-threads=1'],env={'SIO_DENY_DTB':str(a.dtb.resolve())},marker='18 passed; 0 failed')
  core=(module/'core.rs').read_text()
  assert core.count('v[10..14] != PARAMS')==1
  core_test('weak-params',core.replace('v[10..14] != PARAMS','(v[10] >> 24 & 15 != 14 || v[13] & 0x1ff != 16)'), 'exact_four_params_reject_compatible_page_sid_but_other_unqualified_layouts','test result: FAILED. 0 passed; 1 failed')
  # Remove only the actual fixed DART-read guard body; keep all coupled tests.
  start,brace,end=body(core,'read');unguarded=core[:brace+1]+'\n io.read(r).map_err(|_|Fault::Io)\n'+core[end-1:]
  core_test('unguarded-read',unguarded,'each_native_dart_action_has_fresh_pre_post_guard_even_across_advances','test result: FAILED. 0 passed; 1 failed')
  old='let after = self.guard(io, latch)?;';assert core.count(old)==3
  core_test('omit-post-guards',core.replace(old,'let after = before;'),'every_target_action_postchecks_power_pin_and_off_state_before_next_action','test result: FAILED. 0 passed; 1 failed')
  old='self.phase = Phase::Flush2;';assert core.count(old)==1
  core_test('omit-second-flush',core.replace(old,'self.phase = Phase::After;'),'exact_actual46_image_has_four_stores_and_preserves_every_other_word','test result: FAILED. 0 passed; 1 failed')
  wrapper_test('omit-cancellation','control.rs','        self.latch.close();\n        // No remote','        // rejected control: cancellation missing\n        // No remote','tests::close_or_irq_during_actual_guard_cannot_reach_next_dart_store')
  old='''        if self.latch.closed() || p.is_dying() {
            self.close_key(b.key);
            return Err(Error::PeerClosed);
        }'''
  wrapper_test('omit-tail','control.rs',old,'// rejected control: post-unlock tail missing','tests::actual_handle_close_during_io_or_final_success_retains_and_suppresses_receipt')
  wrapper_test('late-reservation','native.rs','RESERVED.store(true, Ordering::Release);','// rejected control: no early reservation','tests::actual_native_reserves_and_latches_early_irq_before_mmio_views_publish')
  wrapper_test('omit-death-io-adapter','control.rs','&mut live,','io,','tests::published_process_death_inside_guard_stops_io_before_later_loss_hook')
  core_test('old-error-mask-admission',core.replace('        || v[16] != 0\n',''),'every_inherited_error_mask_bit_refuses_before_any_store','test result: FAILED. 0 passed; 1 failed')
  wrapper_test('old-error-mask-coupled','core.rs','        || v[16] != 0\n','','native_fault_tests::disabled_dart_reporting_refuses_even_when_masked_aic_level_is_quiet')
  wrapper_test('old-masked-fault-gap','native.rs','self.source.asserted()','false','native_fault_tests::actual_masked_level_path_catches_preclaim_final_audit_and_query_faults')
  directory=work/'controls'/'old-group-admission';directory.mkdir(parents=True)
  bootstrap=(module/'bootstrap.rs').read_text().replace('&& crate::iommu::sio_available()','').replace(' || !crate::iommu::reserve_sio()','').replace('#[path = "../audio_transport_inventory.rs"]','#[path = '+json.dumps(str(module.parent/'audio_transport_inventory.rs'))+']')
  p=directory/'bootstrap.rs';p.write_text(bootstrap)
  controls.append({'name':'old-group-admission','sources':{str(p.relative_to(work)):sha(p)}})
  run('old-group-admission-rejected',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','bootstrap_tests::actual_bootstrap_rejects_coupled_bindings_then_emits_one_narrow_deny_resource','--','--exact','--test-threads=1'],env={'SIO_DENY_BOOTSTRAP_SOURCE':str(p),'SIO_DENY_DTB':str(a.dtb.resolve())},expect=101,marker='MTP -> SIO SID2 must exclude deny admission')
  directory=work/'controls'/'later-registration';directory.mkdir(parents=True)
  p=directory/'dart_groups.rs';old='if r.sio_reserved && conflicts(&streams, irq)';group=(module.parent/'dart_groups.rs').read_text();assert group.count(old)==1;p.write_text(group.replace(old,'if false && conflicts(&streams, irq)'))
  controls.append({'name':'later-registration','sources':{str(p.relative_to(work)):sha(p)}})
  run('later-registration-rejected',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','bootstrap_tests::actual_bootstrap_rejects_coupled_bindings_then_emits_one_narrow_deny_resource','--','--exact','--test-threads=1'],env={'SIO_DENY_GROUP_SOURCE':str(p),'SIO_DENY_DTB':str(a.dtb.resolve())},expect=101,marker='later MTP registration must not escape reservation')
  for name,old,new in [
   ('pcie-existing-registry','!r.groups.iter().any(|g| conflicts_pcie(&g.streams, g.irq))','true'),
   ('pcie-later-registry','if r.pcie_reserved && conflicts_pcie(&streams, irq)','if false && conflicts_pcie(&streams, irq)')]:
   directory=work/'controls'/name;directory.mkdir(parents=True)
   p=directory/'dart_groups.rs';group=(module.parent/'dart_groups.rs').read_text();assert group.count(old)==1;p.write_text(group.replace(old,new))
   controls.append({'name':name,'sources':{str(p.relative_to(work)):sha(p)}})
   run(name+'-rejected',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','bootstrap_tests::actual_bootstrap_rejects_coupled_bindings_then_emits_one_narrow_deny_resource','--','--exact','--test-threads=1'],env={'SIO_DENY_GROUP_SOURCE':str(p),'SIO_DENY_DTB':str(a.dtb.resolve())},expect=101,marker='test result: FAILED. 0 passed; 1 failed')
  run('a64-core',['rustc','--edition=2024','--target','aarch64-unknown-none','--crate-type','rlib','--crate-name','sio_admac_deny',here/'a64.rs','-o',work/'deny.rlib'])
  # The existing exact RO capsule remains byte-compatible; actual grant tests
  # still prove no Physical/WRITE/IRQ/DMA rights in its twenty Memory grants.
  ro=ROOT/'dross/user/apple-audio/tools/transport-ro/Cargo.toml'
  run('legacy-ro-grants',['cargo','test','--offline','--locked','--manifest-path',ro,'--test','grants','--target-dir',work/'ro-cargo','--','--test-threads=1'],env={'AUDIO_TRANSPORT_DTB':str(a.dtb.resolve())},marker='test result: ok.')
  cargo=['cargo','check','--offline','--locked','--manifest-path',ROOT/'dross/Cargo.toml','-p','dross','--features','audit-test','--target-dir',work/'kernel-cargo']
  for label,target in [('a64','aarch64-unknown-none'),('rv','riscv64gc-unknown-none-elf')]:
   run(label+'-init',['cargo','build','--offline','--locked','--manifest-path',ROOT/'dross/Cargo.toml','-p','init','--release','--target',target,'--target-dir',work/'init-cargo'])
   init=work/'init-cargo'/target/'release/init';data=init.read_bytes();assert data[:4]==b'\x7fELF'and int.from_bytes(data[18:20],'little')==(183 if label=='a64'else 243)
   run(label+'-kernel',cargo+['--target',target],env={('DROSS_A64_INIT'if label=='a64'else'DROSS_RV_INIT'):str(init)})
  run('x86-kernel',cargo+['--target','x86_64-unknown-none'])
  depinfo={};generated={};external={}
  for dep in work.rglob('*.d'):
   text=dep.read_text(errors='replace').split('\n\n',1)[0].replace('\\\n',' ')
   if ': 'not in text:continue
   for raw in shlex.split(text.split(': ',1)[1]):
    p=Path(raw);p=(ROOT/'dross'/p if not p.is_absolute()else p).resolve()
    if not p.is_file():continue
    if p.is_relative_to(work):generated[str(p.relative_to(work))]=sha(p)
    elif p.is_relative_to(ROOT):
     rel=str(p.relative_to(ROOT));depinfo[rel]=sha(p);assert before.get(rel)==depinfo[rel],('unbound compiler input',rel)
    else:external[str(p)]=sha(p)
  (evidence/'depinfo.json').write_text(json.dumps({'workspace':depinfo,'generated':generated,'external':external},indent=2)+'\n')
  after=freeze();assert after==before
  assert all(sha(Path(p))==v for p,v in inputs.items());passed=True
 finally:
  (evidence/'sources.json').write_text(json.dumps(before,indent=2)+'\n')
  result={'passed':passed,'scope':'actual-source host core/wrappers, exact Process/close/syscall projections, native adapter/register over ordinary RAM and full architecture typechecks only; no actual SVC/IRQ/MMIO/PMGR transition/native power or high admission','commands':records,'controls':controls,'inputs':inputs,'source_count':len(before),'sources_sha256':sha(evidence/'sources.json'),'source_changes':[p for p,v in before.items()if not(ROOT/p).is_file()or sha(ROOT/p)!=v],'seconds':time.monotonic()-begin}
  (evidence/'acceptance.json').write_text(json.dumps(result,indent=2)+'\n')
 print(json.dumps({'passed':passed,'evidence':str(evidence)}))
if __name__=='__main__':main()
