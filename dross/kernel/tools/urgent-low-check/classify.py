#!/usr/bin/env python3
"""Bind a future private serial receipt to its exact audited ELF. No hardware."""
import argparse, hashlib, json
from observations import decode, receipt, sha
from pathlib import Path

def classify(audit_dir, elf, serial):
    audit=json.loads((audit_dir/'audit.json').read_text())
    data=elf.read_bytes()
    assert b'DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1' in data
    identity=hashlib.sha256(data).hexdigest()
    assert identity==audit['normal_elf_sha256']
    assert audit['pt_load_comparison']['all_PT_LOAD_equal'] and audit['static_extraction_completed']
    assert audit['full_function_union_no_fp_simd_sve_or_state'] and audit['urgent_helper_union_no_indirect_or_unresolved_calls']
    guard = audit['stack']['scope_guard_bytes']
    assert guard in (784, 816) and audit['stack']['normal_low_peak_extra_below_interrupted_sp'] <= guard
    scopes = audit['guarded_scope_cfg']
    read = [s for s in scopes if s['function'] == '<dross::memory::Memory>::read']
    if len(scopes) == 8:
        # Some code generators split backed and zero-filled pages into their own
        # guarded loops. The private trial reads committed data through memcpy.
        assert sorted(s['calls_under_open_f'] for s in read) == [['memcpy'], ['memset']]
        read = [s for s in read if s['calls_under_open_f'] == ['memcpy']]
    else:
        assert len(scopes) == 7
    assert len(read) == 1
    allowed={int(pc,16)for pc in read[0]['visited_pcs']}
    leaf=audit['zero_stack_leaf_bodies']['memcpy'];assert not leaf['calls']and not leaf['sp_changes']
    start=int(leaf['address'],16)
    allowed.update(range(start,start+4*leaf['instruction_count_full_function'],4))
    kind,records=decode(serial)
    observed,values=receipt(records)
    raw=serial.encode('utf-8')if isinstance(serial,str)else serial
    assert values['epoch']==1 and values['pc']in allowed
    assert values['pstate']&0xcf==0x85
    assert 0<values['due']<=values['irq']<=values['action']<=values['readback']<=values['frozen']<=values['due']+20_000_000
    assert 1<=values['copies']<=4_000_000
    return dict(label='NATIVE_URGENT_LOW_COPY_WINDOW_OBSERVED',elf_sha256=identity,**values,
        observation=dict(format=kind,input_sha256=sha(raw),line=observed['line'],header=observed['header'],source_line_sha256=observed['source_line_sha256'],body_sha256=sha(observed['body'])),
        limitation='Trusted private receipt and exact ELF only; no electrical mute, worst-case latency, MMIO completion bound, High or physical fault-tolerance claim.')

def main():
    p=argparse.ArgumentParser(description=__doc__)
    for n in ['audit-dir','elf','serial']:p.add_argument('--'+n,type=Path,required=True)
    a=p.parse_args();print(json.dumps(classify(a.audit_dir,a.elf,a.serial.read_bytes()),indent=2))
if __name__=='__main__':main()
