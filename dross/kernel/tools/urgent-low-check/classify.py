#!/usr/bin/env python3
"""Bind a future private serial receipt to its exact audited ELF. No hardware."""
import argparse, hashlib, json, re
from pathlib import Path

def classify(audit_dir, elf, serial):
    audit=json.loads((audit_dir/'audit.json').read_text())
    data=elf.read_bytes()
    assert b'DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1' in data
    identity=hashlib.sha256(data).hexdigest()
    assert identity==audit['normal_elf_sha256']
    assert audit['pt_load_comparison']['all_PT_LOAD_equal'] and audit['static_extraction_completed']
    assert audit['full_function_union_no_fp_simd_sve_or_state'] and audit['urgent_helper_union_no_indirect_or_unresolved_calls']
    assert audit['stack']['normal_low_peak_extra_below_interrupted_sp']<=audit['stack']['scope_guard_bytes']==784
    assert len(audit['guarded_scope_cfg'])==7
    read=[s for s in audit['guarded_scope_cfg']if s['function']=='<dross::memory::Memory>::read'];assert len(read)==1
    allowed={int(pc,16)for pc in read[0]['visited_pcs']}
    leaf=audit['zero_stack_leaf_bodies']['memcpy'];assert not leaf['calls']and not leaf['sp_changes']
    start=int(leaf['address'],16)
    allowed.update(range(start,start+4*leaf['instruction_count_full_function'],4))
    lines=[s for s in serial.splitlines()if s.startswith('URGENT_LOW_WINDOW_OBSERVED ')]
    assert len(lines)==1
    fields=dict(re.findall(r'(epoch|due|pc|pstate|irq|action|readback|frozen|copies)=(0x[0-9a-fA-F]+|[0-9]+)',lines[0]));assert len(fields)==9
    values={k:int(v,0)for k,v in fields.items()}
    assert values['epoch']==1 and values['pc']in allowed
    assert values['pstate']&0xcf==0x85
    assert 0<values['due']<=values['irq']<=values['action']<=values['readback']<=values['frozen']<=values['due']+20_000_000
    assert 1<=values['copies']<=4_000_000
    return dict(label='NATIVE_URGENT_LOW_COPY_WINDOW_OBSERVED',elf_sha256=identity,**values,
        limitation='Trusted private receipt and exact ELF only; no electrical mute, worst-case latency, MMIO completion bound, High or physical fault-tolerance claim.')

def main():
    p=argparse.ArgumentParser(description=__doc__)
    for n in ['audit-dir','elf','serial']:p.add_argument('--'+n,type=Path,required=True)
    a=p.parse_args();print(json.dumps(classify(a.audit_dir,a.elf,a.serial.read_text()),indent=2))
if __name__=='__main__':main()
