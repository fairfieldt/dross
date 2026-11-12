#!/usr/bin/env python3
"""Exact private urgent observer host adapters and rejected source controls. No hardware."""
import argparse, hashlib, json, os, subprocess
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for n in ['work','evidence']:p.add_argument('--'+n,type=Path,required=True)
 a=p.parse_args();work=a.work.resolve();ev=a.evidence.resolve()
 assert work.is_relative_to(ROOT/'target')and not work.exists()
 assert'results'in ev.parts and'target'not in ev.parts and not ev.exists()
 work.mkdir(parents=True);ev.mkdir(parents=True);records=[]
 src=ROOT/'dross/kernel/src/platform/aarch64/audio_cutoff/urgent.rs';text=src.read_text();manifest=Path(__file__).with_name('Cargo.toml')
 def run(name,test=None,source=None):
  cmd=['cargo','test','--offline','--locked','--manifest-path',str(manifest),'--target-dir',str(work/'cargo')]
  if test:cmd += ['urgent::tests::'+test]
  cmd += ['--','--test-threads=1']+(['--exact']if test else[])
  env={'URGENT_LOW_SOURCE':str(source)}if source else{}
  with(ev/(name+'.log')).open('w')as f:r=subprocess.run(cmd,cwd=ROOT,env=dict(os.environ,**env),stdout=f,stderr=subprocess.STDOUT)
  expect=101 if source else 0;records.append(dict(name=name,argv=cmd,env=env,status=r.returncode,expected=expect,source_sha256=sha(source or src)));(ev/'commands.json').write_text(json.dumps(records,indent=2)+'\n')
  log=(ev/(name+'.log')).read_text();assert r.returncode==expect
  assert ('test result: FAILED. 0 passed; 1 failed'in log)if source else('20 passed; 0 failed'in log)
 run('host')
 controls=[
 ('marker',' && marker','', 'missing_preentry_marker_cannot_pass'),
 ('urgent','urgent && enclosing','enclosing','ordinary_delivery_cannot_pass'),
 ('epoch',' && epoch == EPOCH.load(Relaxed)','', 'wrong_epoch_cannot_pass'),
 ('deadline',' && due == DUE.load(Relaxed)','', 'replacement_deadline_cannot_pass'),
 ('generation',' && generation == 1','', 'second_generation_cannot_pass'),
 ('high',' && counts == (1,0)','', 'high_write_cannot_pass'),
 ('saved-mask',' && pstate & 0xc0 == 0x80','', 'wrong_saved_pstate_cannot_pass'),
 ('frozen',' && !DONE.load(Relaxed)','', 'later_irq_cannot_overwrite_frozen_frame'),
 ]
 for name,old,new,test in controls:
  assert old in text;source=work/(name+'.rs');source.write_text(text.replace(old,new));run(name,test,source)
 for fn,test in [
  ('capture','secondary_after_capture_cannot_erase_cpu0_witness'),
  ('timer_begin','secondary_after_timer_begin_cannot_erase_cpu0_witness'),
  ('timer_end','secondary_after_capture_cannot_erase_cpu0_witness'),
  ('completed','secondary_completion_cannot_borrow_live_cpu0_witness')]:
  begin=text.index('pub(crate) fn '+fn+'(');guard=text.index('    if crate::cpu::index() != 0 { return; }',begin)
  source=work/('secondary-'+fn+'.rs');source.write_text(text[:guard]+text[guard:].replace('    if crate::cpu::index() != 0 { return; }','',1));run('secondary-'+fn,test,source)
 # Source wiring is reviewed as well as the observer, never inferred from RAM adapters.
 trap=(ROOT/'dross/kernel/src/arch/aarch64/interrupts.rs').read_text();assert trap.index('urgent::capture')<trap.index('crate::irq::dispatch_fiq_urgent();')
 aic=(ROOT/'dross/kernel/src/platform/aarch64/aic.rs').read_text();branch=aic[aic.index('if timer & 7 == 5 {'):aic.index('if ipi & 1 != 0 {')]
 assert branch.index('urgent::timer_begin')<branch.index('generic_timer::fired')<branch.index('audio_cutoff::timer_irq')<branch.index('urgent::timer_end')
 low=(ROOT/'dross/kernel/src/platform/aarch64/audio_cutoff/low.rs').read_text();assert low.count('urgent::completed')==1;assert low.index('self.last_ns = w.completed_ns;')<low.index('urgent::completed')
 mod=(ROOT/'dross/kernel/src/platform/aarch64/audio_cutoff/mod.rs').read_text();assert 'if op == abi::LOW_CHECK && epoch == 1' in mod;assert mod.index('urgent::prepare()?')<mod.index('let result = controller.request')<mod.index('urgent::run(trial, epoch, due)')
 assert src.read_text()==text
 (ev/'acceptance.json').write_text(json.dumps(dict(passed=True,host=20,rejected_controls=len(controls)+4,actual_source_sha256=sha(src),scope='Exact observer/loop with RAM Memory, time, CPU, DAIF and FIQ/Low event adapters; no actual Apple FIQ or MMIO. Terminal is a host unwind adapter. Cross/CPU/codegen checks recorded separately.'),indent=2)+'\n')
if __name__=='__main__':main()
