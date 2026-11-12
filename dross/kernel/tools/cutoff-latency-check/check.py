#!/usr/bin/env python3
"""Source/CPU-only urgent-cutoff prototype; never a physical/test boot packet."""
import argparse,hashlib,json,os,shlex,shutil,subprocess,sys,time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def sources():
 out={}
 for base,dirs,names in os.walk(ROOT):
  dirs[:]=[d for d in dirs if d not in ['target','__pycache__','.git']]
  for n in names:
   p=Path(base)/n;out[str(p.relative_to(ROOT))]=sha(p)
 return out
def main():
 ap=argparse.ArgumentParser(description=__doc__)
 for n in ['work','evidence','baseline','repo']:ap.add_argument('--'+n,type=Path,required=True)
 ap.add_argument('--baseline-commit',default='31da6692ecf3b5a0bcf680882583edef93aa03fd')
 ap.add_argument('--cpus',nargs='+',type=int,choices=[1,4],default=[1,4])
 a=ap.parse_args();work=a.work.resolve();ev=a.evidence.resolve();repo=a.repo.resolve();here=Path(__file__).resolve().parent
 assert not work.exists()and work.is_relative_to(ROOT/'target');assert not ev.exists()and'results'in ev.parts and'target'not in ev.parts
 base=json.loads(a.baseline.read_text());assert base['base_commit']==a.baseline_commit;assert all(sha(ROOT/p)==v for p,v in base['frozen43'].items())
 before=sources();tools={n:repo/'dross'/n for n in ['aarch64/image.py','aarch64/run.py','rv64/module.py']};external={str(p):sha(p)for p in list(tools.values())+[a.baseline]};work.mkdir(parents=True);ev.mkdir(parents=True);records=[];controls=[];passed=False;begin=time.monotonic()
 def run(name,cmd,env=None,expect=0,marker=None,timeout=180):
  t=time.monotonic();path=ev/(name+'.log');actual=dict(os.environ,**(env or{}));argv=list(map(str,cmd))
  status=None;error=None
  with path.open('w')as log:
   try:status=subprocess.run(argv,cwd=ROOT/'dross',env=actual,stdout=log,stderr=subprocess.STDOUT,timeout=timeout).returncode
   except subprocess.TimeoutExpired as exc:error=str(exc)
  records.append({'name':name,'argv':argv,'cwd':str(ROOT/'dross'),'env':env or{},'status':status,'expected':expect,'error':error,'seconds':time.monotonic()-t,'log_sha256':sha(path)});(ev/'commands.json').write_text(json.dumps(records,indent=2)+'\n')
  assert error is None and status==expect and(marker is None or marker in path.read_text()),name
 def control(name,relative,old,new,test,extra=()):
  directory=work/'controls'/name
  for rel in [relative,*extra]:
   target=directory/rel;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes((ROOT/'dross/kernel/src'/rel).read_bytes())
  p=directory/relative;text=p.read_text();assert text.count(old)==1,(name,text.count(old));p.write_text(text.replace(old,new))
  controls.append({'name':name,'test':test,'sources':{str(p.relative_to(work)):sha(p)for p in directory.rglob('*')if p.is_file()}})
  run(name,['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo',test,'--','--exact','--test-threads=1'],env={'CUTOFF_LATENCY_SOURCES':str(directory)},expect=101,marker='test result: FAILED. 0 passed; 1 failed')
 try:
  run('host',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','--','--test-threads=1'],marker='52 passed; 0 failed')
  control('late-publish','platform/aarch64/audio_cutoff/pending.rs','''        self.publish(entry_ns);
        // Store/load handshake with notify_pending after the owner unlocks.
        core::sync::atomic::fence(Ordering::SeqCst);
        try_lock()''','''        let value=try_lock();self.publish(entry_ns);value''','tests::pending_intent_precedes_try_lock_and_retains_first_irq_timestamp',extra=['platform/aarch64/audio_cutoff/gate.rs'])
  control('ordinary-in-urgent','platform/aarch64/aic.rs','if !urgent {','if true {','tests::masked_copy_scope_expiry_does_not_enter_scheduler_or_foreign_lock')
  # Remove all local comparator transaction guards as one rejected control.
  directory=work/'controls/unmasked-comparator';p=directory/'platform/aarch64/generic_timer.rs';p.parent.mkdir(parents=True);text=(ROOT/'dross/kernel/src/platform/aarch64/generic_timer.rs').read_text();assert text.count('    let _mask = Mask::new();')==3;p.write_text(text.replace('    let _mask = Mask::new();','    // rejected control: unmasked cache/register transaction'))
  controls.append({'name':'unmasked-comparator','sources':{str(p.relative_to(work)):sha(p)}})
  run('unmasked-comparator',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','tests::cache_and_comparator_cannot_be_split_by_fiq','--','--exact','--test-threads=1'],env={'CUTOFF_LATENCY_SOURCES':str(directory)},expect=101,marker='test result: FAILED. 0 passed; 1 failed')
  # Skip only the ordinary Gate owner's after-unlock notification.
  directory=work/'controls/omit-unlock-notify';p=directory/'platform/aarch64/audio_cutoff/gate.rs';p.parent.mkdir(parents=True);text=(ROOT/'dross/kernel/src/platform/aarch64/audio_cutoff/gate.rs').read_text();assert text.count('        self.notify_pending();')==2;p.write_text(text.replace('        self.notify_pending();','        // rejected control: no post-unlock notification',1));shutil.copy2(ROOT/'dross/kernel/src/platform/aarch64/audio_cutoff/pending.rs',p.with_name('pending.rs'))
  controls.append({'name':'omit-unlock-notify','sources':{str(p.relative_to(work)):sha(p)for p in directory.rglob('*.rs')}})
  run('omit-unlock-notify',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','tests::actual_gate_irq_try_never_waits_for_remote_owner_and_postunlock_notifies','--','--exact','--test-threads=1'],env={'CUTOFF_LATENCY_SOURCES':str(directory)},expect=101,marker='test result: FAILED. 0 passed; 1 failed')
  directory=work/'controls/no-copy-window';p=directory/'memory.rs';p.parent.mkdir(parents=True);text=(ROOT/'dross/kernel/src/memory.rs').read_text();assert text.count('let _cutoff=crate::irq::cutoff_window();')==3;p.write_text(text.replace('let _cutoff=crate::irq::cutoff_window();','let _cutoff=();'))
  controls.append({'name':'no-copy-window','sources':{str(p.relative_to(work)):sha(p)}})
  run('no-copy-window',['cargo','test','--offline','--locked','--manifest-path',here/'Cargo.toml','--target-dir',work/'host-cargo','tests::actual_ram_byte_loops_keep_bytes_and_deliver_only_cutoff_inside_foreign_lock','--','--exact','--test-threads=1'],env={'CUTOFF_LATENCY_SOURCES':str(directory)},expect=101,marker='test result: FAILED. 0 passed; 1 failed')
  control('urgent-formatting','platform/aarch64/aic.rs','if urgent && !handled {','if false {','tests::unsupported_or_wrong_cpu_urgent_fiq_stops_without_ordinary_work')
  control('misclassify-context','platform/aarch64/fiq.rs','pstate & 0xf == 5 && pstate & (1 << 7) != 0','false','tests::masked_copy_scope_expiry_does_not_enter_scheduler_or_foreign_lock')
  control('callback-window','mem/address_space.rs','''            // The callback may wake an indirect Waiter; its stack is not a closed leaf.
            return Ok(with_sum(|| f(ptr as *mut u8)));''','''            return Ok(with_sum(|| { let _cutoff=crate::irq::cutoff_window(); f(ptr as *mut u8) }));''','tests::actual_usercopy_callbacks_stay_masked_even_for_valid_ram')
  control('omit-stack-reserve','platform/aarch64/irq.rs','if !cutoff_stack_room(sp, limit, top) {','if false {','tests::stack_reserve_boundary_and_invalid_bounds_keep_f_masked')
  run('old42',['cargo','test','--offline','--locked','--manifest-path',ROOT/'dross/user/apple-audio/tools/cutoff-check/model/Cargo.toml','--target-dir',work/'old-model','--','--test-threads=1'],marker='42 passed; 0 failed')
  flags='-C link-arg=-zmax-page-size=4096';target='aarch64-unknown-none';kernel_target='aarch64-unknown-none-softfloat'
  run('a64-rv-smoke',['cargo','build','--offline','--locked','--release','--manifest-path',ROOT/'dross/Cargo.toml','-p','rv-smoke','--target',target,'--target-dir',work/'cargo'],env={'RUSTFLAGS':flags})
  smoke=work/'rv-smoke';run('compact-smoke',[sys.executable,'-B',tools['rv64/module.py'],work/'cargo'/target/'release/rv-smoke',smoke])
  run('a64-kernel',['cargo','build','--offline','--locked','--release','--manifest-path',ROOT/'dross/Cargo.toml','-p','dross','--features','audit-test','--target',kernel_target,'--target-dir',work/'cargo'],env={'RUSTFLAGS':flags,'DROSS_A64_INIT':str(smoke)})
  image=work/'cpu-only.Image';run('image',[sys.executable,'-B',tools['aarch64/image.py'],work/'cargo'/kernel_target/'release/dross',image])
  for cpus in a.cpus:
   run(f'cpu{cpus}',[sys.executable,'-B',tools['aarch64/run.py'],'--no-build','--image',image,'--cpus',str(cpus),'--timeout','45','--log',ev/f'cpu{cpus}-serial.log'],timeout=55)
   log=(ev/f'cpu{cpus}.log').read_text();assert 'shutdown (success)'in log and not any(s in log for s in ['panicked at','panic on cpu','shutdown (failure)'])
  run('normal-init',['cargo','build','--offline','--locked','--release','--manifest-path',ROOT/'dross/Cargo.toml','-p','init','--target',target,'--target-dir',work/'normal-cargo'],env={'RUSTFLAGS':flags})
  normal_init=work/'normal-init';run('compact-normal-init',[sys.executable,'-B',tools['rv64/module.py'],work/'normal-cargo'/target/'release/init',normal_init])
  run('normal-kernel',['cargo','build','--offline','--locked','--release','--manifest-path',ROOT/'dross/Cargo.toml','-p','dross','--target',kernel_target,'--target-dir',work/'normal-cargo'],env={'RUSTFLAGS':flags,'DROSS_A64_INIT':str(normal_init)})
  run('normal-image',[sys.executable,'-B',tools['aarch64/image.py'],work/'normal-cargo'/kernel_target/'release/dross',work/'normal.Image'])
  (ev/'artifacts.json').write_text(json.dumps({str(p.relative_to(work)):{'sha256':sha(p),'bytes':p.stat().st_size,'physical_eligible':False}for p in[smoke,image,normal_init,work/'normal.Image',work/'normal-cargo'/kernel_target/'release/dross']},indent=2)+'\n')
  common=['cargo','check','--offline','--locked','--manifest-path',ROOT/'dross/Cargo.toml','-p','dross','--features','audit-test','--target-dir',work/'cargo']
  run('x86',common+['--target','x86_64-unknown-none'])
  rv='riscv64gc-unknown-none-elf';run('rv-init',['cargo','build','--offline','--locked','--release','--manifest-path',ROOT/'dross/Cargo.toml','-p','init','--target',rv,'--target-dir',work/'rv-cargo']);run('rv',common+['--target',rv],env={'DROSS_RV_INIT':str(work/'rv-cargo'/rv/'release/init')})
  depinfo={};generated={};external_deps={}
  for dep in work.rglob('*.d'):
   text=dep.read_text(errors='replace').split('\n\n',1)[0].replace('\\\n',' ')
   if ': 'not in text:continue
   for raw in shlex.split(text.split(': ',1)[1]):
    p=Path(raw);p=(ROOT/'dross'/p if not p.is_absolute()else p).resolve()
    if not p.is_file():continue
    if p.is_relative_to(work):generated[str(p.relative_to(work))]=sha(p)
    elif p.is_relative_to(ROOT):rel=str(p.relative_to(ROOT));depinfo[rel]=sha(p);assert before.get(rel)==depinfo[rel],rel
    else:external_deps[str(p)]=sha(p)
  (ev/'depinfo.json').write_text(json.dumps({'workspace':depinfo,'generated':generated,'external':external_deps},indent=2)+'\n')
  assert sources()==before;assert all(sha(ROOT/p)==v for p,v in base['frozen43'].items());assert all(sha(Path(p))==v for p,v in external.items());passed=True
 finally:
  (ev/'sources.json').write_text(json.dumps(before,indent=2)+'\n');(ev/'acceptance.json').write_text(json.dumps({'passed':passed,'scope':'unapplied scoped latency successor; host exact Rust projections and actual Gate/Low/Controller, ordinary4CPU GIC timer smoke plus3arch gates. DAIF/sysreg/IRQ/Memory backends in the urgent host fixture are modeled. No actual Apple FIQ delivery, GPIO, native timing, high/physical bound or SDZ proof. CPU-only embedded-rv-smoke image is never a physical image.','baseline_sha256':sha(a.baseline),'frozen43_unchanged':all(sha(ROOT/p)==v for p,v in base['frozen43'].items()),'commands':records,'controls':controls,'sources_sha256':sha(ev/'sources.json'),'source_count':len(before),'source_changes':[p for p,v in before.items()if sha(ROOT/p)!=v],'external':external,'seconds':time.monotonic()-begin},indent=2)+'\n')
 print(json.dumps({'passed':passed,'evidence':str(ev)}))
if __name__=='__main__':main()
