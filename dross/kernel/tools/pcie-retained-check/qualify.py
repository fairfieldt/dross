#!/usr/bin/env python3
"""Source-bound host/cross qualification; never accesses a physical device."""
import argparse, hashlib, json, os, shlex, shutil, subprocess, time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
GROUPS=('dross/kernel','dross/abi','dross/bootinfo','dross/pmm','dross/acpi','dross/acpi-runtime','dross/user/rt','dross/user/init','dross/user/deck-power')
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def freeze():
 files={ROOT/p for p in ('dross/Cargo.toml','dross/Cargo.lock','dross/.cargo/config.toml','dross/user/user.ld')}
 for group in GROUPS:
  files.update(p for p in (ROOT/group).rglob('*') if p.is_file() and not {'target','__pycache__'}.intersection(p.relative_to(ROOT/group).parts))
 return {str(p.relative_to(ROOT)):sha(p) for p in sorted(files)}
def coverage(work,sources,inputs):
 owned={};generated={};external={};bound_inputs={};missing=[]
 for dep in work.rglob('*.d'):
  text=dep.read_text(errors='replace').split('\n\n',1)[0].replace('\\\n',' ')
  if ': 'not in text:continue
  for raw in shlex.split(text.split(': ',1)[1]):
   p=Path(raw);p=(ROOT/'dross'/p if not p.is_absolute()else p).resolve()
   if not p.is_file():continue
   if str(p) in inputs:
    bound_inputs[str(p)]=sha(p)
    if inputs[str(p)]!=bound_inputs[str(p)]:missing.append(str(p))
   elif p.is_relative_to(work):generated[str(p.relative_to(work))]=sha(p)
   elif p.is_relative_to(ROOT):
    rel=str(p.relative_to(ROOT));owned[rel]=sha(p)
    if sources.get(rel)!=owned[rel]:missing.append(rel)
   else:external[str(p)]=sha(p)
 if missing:raise RuntimeError(f'unbound compiler inputs: {sorted(set(missing))}')
 return {'workspace':owned,'generated':generated,'external':external,'bound_inputs':bound_inputs,'missing':missing}
def main():
 ap=argparse.ArgumentParser(description=__doc__);ap.add_argument('--work',type=Path,required=True);ap.add_argument('--results',type=Path,required=True);ap.add_argument('--dtb',type=Path,required=True);ap.add_argument('--a64-init',type=Path,required=True);a=ap.parse_args()
 work=a.work.resolve();namespace=(ROOT/'target/apple-m2/pcie-retained-check').resolve()
 if work==namespace or not work.is_relative_to(namespace) or work.exists():raise SystemExit('work must be a fresh child of this checkout target/apple-m2/pcie-retained-check')
 a.results.mkdir(parents=True,exist_ok=True);work.mkdir(parents=True)
 if sha(a.dtb)!='b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577':raise SystemExit('wrong mandatory bootstrap DTB fixture')
 init=a.a64_init.resolve();raw=init.read_bytes()
 if raw[:4]!=b'\x7fELF' or int.from_bytes(raw[18:20],'little')!=183:raise SystemExit('A64 init must be a real AArch64 ELF')
 before=freeze();inputs={str(p.resolve()):sha(p) for p in (a.dtb,init)};records=[]
 def run(label,cmd,env=None,expected=0,marker=None):
  t=time.monotonic();path=a.results/(label+'.log')
  with path.open('w')as log:r=subprocess.run(cmd,cwd=ROOT/'dross',env=env,stdout=log,stderr=subprocess.STDOUT,timeout=180)
  text=path.read_text();ok=r.returncode==expected and (marker is None or marker in text)
  record={'label':label,'command':list(map(str,cmd)),'cwd':str(ROOT/'dross'),'status':r.returncode,'expected':expected,'seconds':time.monotonic()-t,'passed':ok,'log_sha256':sha(path)};records.append(record)
  (a.results/(label+'.json')).write_text(json.dumps(record,indent=2)+'\n')
  if not ok:raise RuntimeError(f'{label}: qualification failed; see {path}')
 env=os.environ.copy();env['DROSS_PCIE_TEST_DTB']=str(a.dtb.resolve());env['DROSS_A64_INIT']=str(init)
 host=['cargo','test','--offline','--locked','--manifest-path',str(ROOT/'dross/kernel/tools/pcie-retained-check/Cargo.toml'),'--target-dir',str(work/'host-cargo')]
 run('host',host+['--','--test-threads=1'],env,marker='68 passed; 0 failed; 0 ignored')
 # Actual source negative controls, never production changes or runtime knobs.
 control=work/'control';shutil.copytree(ROOT/'dross/kernel',control/'dross/kernel',ignore=shutil.ignore_patterns('target','__pycache__'))
 shutil.copytree(ROOT/'dross/abi',control/'dross/abi')
 owner=control/'dross/kernel/src/platform/aarch64/pcie_dma/owner.rs';text=owner.read_text();needle='if lease.closing.load(Ordering::Acquire){self.engine.lock().seal(lease);return Err(Error::AccessDenied)}';assert text.count(needle)==1;owner.write_text(text.replace(needle,'if false && lease.closing.load(Ordering::Acquire){self.engine.lock().seal(lease);return Err(Error::AccessDenied)}'))
 core=control/'dross/kernel/src/platform/aarch64/pcie_dma/core.rs';text=core.read_text();hold='        state.mappings.push(Mapping { _memory: memory, iova, length });';assert text.count(hold)==1;text=text.replace(hold,'        // Negative control: backing custody deferred until success.');needle='''        if result.is_err() || !lease.live() { self.trace.returned();self.seal(lease); return result.and(Err(Error::AccessDenied)); }
        Ok(())''';assert text.count(needle)==1;text=text.replace(needle,needle.replace('        Ok(())','        self.state.as_mut().unwrap().mappings.push(Mapping { _memory: memory, iova, length });\n        Ok(())'));core.write_text(text)
 controls={str(p.relative_to(control)):sha(p) for p in (owner,core)}
 controlcmd=['cargo','test','--offline','--locked','--manifest-path',str(control/'dross/kernel/tools/pcie-retained-check/Cargo.toml'),'--target-dir',str(work/'control-cargo')]
 for label,test in [('control-tail','callback_after_final_success_under_gate_repairs_before_return'),('control-custody','post_pte_flush_failure_retains_memory_tables_and_account_after_error')]:
  run(label,controlcmd+[test,'--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 # A rejected owner may already hold Engine in the same context: logging
 # must return unavailable without waiting. The control fails within500ms.
 owner_text=owner.read_text();needle='self.engine.try_lock().map(|engine|engine.diagnostic()).unwrap_or_else(Trace::unavailable)';assert owner_text.count(needle)==1;owner.write_text(owner_text.replace(needle,'self.engine.lock().diagnostic()'))
 run('control-report-wait',controlcmd+['rejected_owner_diagnostic_never_waits_for_same_context_engine','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 owner.write_text(owner_text)
 # Deliberately unsupported status masking must fail the exact raw-manifest test.
 config=control/'dross/kernel/src/platform/aarch64/pcie_dma/config.rs';text=config.read_text();needle='#[derive(Debug, PartialEq, Eq)]\npub struct Manifest';assert text.count(needle)==1
 text=text.replace(needle,'#[derive(Debug)]\npub struct Manifest')
 text+='\nimpl PartialEq for Manifest{fn eq(&self,b:&Self)->bool{self.words.len()==b.words.len()&&self.words.iter().zip(&b.words).all(|(a,b)|{let mask=if a.rid==0&&matches!(a.offset,4|0x1c){0xffff}else{u32::MAX};a.rid==b.rid&&a.offset==b.offset&&a.value&mask==b.value&mask})}}\nimpl Eq for Manifest{}\n';config.write_text(text)
 controls[str(config.relative_to(control))]=sha(config)
 run('control-status-mask',controlcmd+['later_status_clear_and_toggle_remain_exact_busy_even_when_probes_reassert','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 # Restore unmodified candidate before the new ordering controls.
 config.write_text((ROOT/'dross/kernel/src/platform/aarch64/pcie_dma/config.rs').read_text())
 core_text=(ROOT/'dross/kernel/src/platform/aarch64/pcie_dma/core.rs').read_text();needle='a.trace.stage(Stage::Discovery);config::discover(&mut a)?;';assert core_text.count(needle)==1
 core.write_text(core_text.replace(needle,'a.trace.stage(Stage::Discovery);'))
 run('control-no-initial-sweep',controlcmd+['actual49_self_set_status_old_busy_new_claim_preserves_both_full_raw_manifests','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(core.relative_to(control))+'-no-discovery']=sha(core);core.write_text(core_text)
 config_text=config.read_text();needle='pub fn inspect(io: &mut impl Read) -> Result<Manifest, Error> {';assert config_text.count(needle)==1
 config.write_text(config_text.replace(needle,needle+'\n    discover(io)?; // forbidden per-manifest priming control'))
 run('control-per-manifest-prime',controlcmd+['later_status_clear_and_toggle_remain_exact_busy_even_when_probes_reassert','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(config.relative_to(control))+'-per-manifest']=sha(config);config.write_text(config_text)
 core.write_text(core_text.replace('config::discover(&mut a)?;','config::discover(&mut a)?;a.until=a.last.saturating_add(LIMIT_NS);'))
 run('control-renewed-budget',controlcmd+['initial_presweep_cost_is_bounded_and_uses_original_deadline','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(core.relative_to(control))+'-renewed-budget']=sha(core);core.write_text(core_text)
 run('presweep-cost',host+['initial_presweep_cost_is_bounded_and_uses_original_deadline','--','--test-threads=1','--nocapture'],env,marker='1 passed; 0 failed')
 # Fault/control guards are qualification mutations only. They must expose a
 # real reopen or late ACK, never a compiler error or enabled native profile.
 fault=control/'dross/kernel/src/platform/aarch64/pcie_dma/fault.rs';fault_text=fault.read_text();needle='if s.closed||self.scope.poisoned(){return Err(Error::AccessDenied)}';assert fault_text.count(needle)==2
 fault.write_text(fault_text.replace(needle,'if false && (s.closed||self.scope.poisoned()){return Err(Error::AccessDenied)}',1))
 run('control-dart-reopen',controlcmd+['coupled_reentrant_fault_between_guard_and_each_initial_commit_never_reopens','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(fault.relative_to(control))]=sha(fault);fault.write_text(fault_text)
 bindings=control/'dross/kernel/src/platform/aarch64/aic_bindings.rs';binding_text=bindings.read_text();needle='if let Some(g)=b.guard{if !g.live(){return Err(Error::AccessDenied)}';assert binding_text.count(needle)==1
 bindings.write_text(binding_text.replace(needle,'if let Some(g)=b.guard{if false && !g.live(){return Err(Error::AccessDenied)}'))
 run('control-late-ack',controlcmd+['aliased_late_ack_never_rearms_poisoned_future_guarded_binding','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(bindings.relative_to(control))]=sha(bindings);bindings.write_text(binding_text)
 # Delaying publication until normal capture return must lose a CPU-unwind
 # prefix and fail; this does not simulate native abort recovery.
 fault_text=fault.read_text();start=fault_text.index('  let sampled_ns=s.io.now();');end=fault_text.index('\n pub fn evidence',start);body=fault_text[start:end]
 body=body.replace('s.event=Some(Evidence{','let mut scratch_event=Some(Evidence{').replace('s.event.as_mut()','scratch_event.as_mut()')
 body=body.replace('Self::block(&mut s);','s.event=scratch_event;Self::block(&mut s);')
 fault.write_text(fault_text[:start]+body+fault_text[end:])
 run('control-first-prefix',controlcmd+['preallocated_prefix_survives_cpu_unwind_before_capture_completion','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(fault.relative_to(control))+'-delayed-prefix']=sha(fault);fault.write_text(fault_text)
 # Independent zero-mask guards: inherited suppression must refuse before
 # any control store; a suppression introduced at qualification must not arm782.
 clean_core=(ROOT/'dross/kernel/src/platform/aarch64/pcie_dma/core.rs').read_text()
 needle='        a.expect(Register::Dart(0x104),0,u32::MAX,Error::Busy)?;\n';assert clean_core.count(needle)==1
 core.write_text(clean_core.replace(needle,''))
 run('control-inherited-mask',controlcmd+['coupled_every_inherited_error_mask_refuses_create_before_store_and_arm','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(core.relative_to(control))+'-no-initial-mask']=sha(core);core.write_text(clean_core)
 needle='  Self::safe(&mut s.io)?;if s.io.dart(0x104)?!=0{return Err(Error::Busy)}\n';assert fault_text.count(needle)==1
 fault.write_text(fault_text.replace(needle,''))
 run('control-final-mask',controlcmd+['coupled_mask_appearing_before_qualify_never_arms_fault','--','--test-threads=1'],env,expected=101,marker='test result: FAILED. 0 passed; 1 failed')
 controls[str(fault.relative_to(control))+'-no-final-mask']=sha(fault);fault.write_text(fault_text)
 cargo=['cargo','check','--offline','--locked','--manifest-path',str(ROOT/'dross/Cargo.toml'),'-p','dross','--features','audit-test','--target-dir',str(work/'kernel-cargo')]
 run('a64',cargo+['--target','aarch64-unknown-none'],env)
 run('x86',cargo+['--target','x86_64-unknown-none'],env)
 rvtarget='riscv64gc-unknown-none-elf';rvcargo=work/'rv-cargo'
 run('rv-init',['cargo','build','--offline','--locked','--manifest-path',str(ROOT/'dross/Cargo.toml'),'-p','init','--target',rvtarget,'--release','--target-dir',str(rvcargo)],env)
 rvinit=rvcargo/rvtarget/'release/init';rv=rvinit.read_bytes();assert rv[:4]==b'\x7fELF' and int.from_bytes(rv[18:20],'little')==243
 env['DROSS_RV_INIT']=str(rvinit);run('rv',cargo+['--target',rvtarget],env)
 depinfo=coverage(work,before,inputs)
 (a.results/'depinfo.json').write_text(json.dumps(depinfo,indent=2)+'\n')
 after=freeze();changes=[p for p in before.keys()|after.keys() if before.get(p)!=after.get(p)]
 assert not changes and all(sha(Path(p))==v for p,v in inputs.items())
 (a.results/'sources.json').write_text(json.dumps(before,indent=2)+'\n')
 result={'passed':True,'root':str(ROOT),'work':str(work),'tool_sha256':sha(Path(__file__)),'sources_sha256':sha(a.results/'sources.json'),'source_count':len(before),'actual_depinfo_workspace_count':len(depinfo['workspace']),'depinfo_sha256':sha(a.results/'depinfo.json'),'source_changes':changes,'inputs':inputs,'commands':records,'control_sources':controls,'rv_init_sha256':sha(rvinit),'scope':'actual-source CPU policy/owner/Account/bootstrap plus preallocated fault/poison/AIC guard, inherited/final zero ERROR_MASK admission and host DAIF model;3arch checks only. No native fault delivery, endpoint DMA, timing/DAIF execution, cache coherency or runtime stop proof'}
 (a.results/'acceptance.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps({'passed':True,'acceptance':str(a.results/'acceptance.json')}))
if __name__=='__main__':main()
