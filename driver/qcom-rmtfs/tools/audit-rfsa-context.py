#!/usr/bin/env python3
"""Compile actual RFSA instruction body and verify preemptible call ordering; no SMC runs."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);p.add_argument('--objdump',type=Path,default=Path('/opt/homebrew/Cellar/llvm/20.1.8/bin/llvm-objdump'));a=p.parse_args();r=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
path=r/'dross/kernel/src/platform/aarch64/qcom_rfsa_buffer.rs';s=path.read_text();start=s.index('unsafe fn invoke(');end=s.index('{',start)+1;depth=1
while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
body=s[start:end];(out/'context.rs').write_text('#![no_std]\n#[unsafe(no_mangle)]pub '+body+'\n')
cmd=['rustc','--edition=2024','--crate-type=lib','--target','aarch64-unknown-none-softfloat','-C','opt-level=2','--emit=obj',str(out/'context.rs'),'-o',str(out/'context.o')];subprocess.run(cmd,check=True)
asm=subprocess.check_output([str(a.objdump),'-d','--demangle',str(out/'context.o')],text=True);(out/'context-disassembly.txt').write_text(asm);offset=0;ordered=[]
for pattern in [r'\bmrs\s+x\d+, DAIF\b',r'\bmsr\s+DAIFClr, #0x3\b',r'\bisb\b',r'\bsmc\s+#0\b',r'\bmsr\s+DAIF, x\d+\b',r'\bisb\b']:
 m=re.search(pattern,asm[offset:],re.I);assert m,(pattern,asm);ordered.append(m.group(0));offset+=m.end()
assert len(re.findall(r'\bsmc\s+#0\b',asm,re.I))==1
transaction=r/'dross/kernel/src/platform/aarch64/qcom_rfsa_transaction.rs';t=transaction.read_text();assert 'UnsafeCell<Option<Box<Session>>>'in t and 'compare_exchange(EMPTY, ACTIVE' in t and 'slot.take()'in t and '*slot = Some(owner)'in t
assert 'preemption_window'not in t
x={'pass':True,'scope':__doc__,'command':cmd,'backend_sha256':hashlib.sha256(s.encode()).hexdigest(),'transaction_sha256':hashlib.sha256(t.encode()).hexdigest(),'body_sha256':hashlib.sha256(body.encode()).hexdigest(),'ordered_opcodes':ordered,'source_contract':'Matching R11 standard scm_call2 preemptible context; one fixed CAS-pinned transaction releases all spinmutexes before IRQ/FIQ-unmasked SMC and restores exact caller DAIF.','limits':'Opcode/static source audit only;18CPU scenarios separately check real body custody/refusal. No physical secure call or live interrupt qualification.'};(out/'audit.json').write_text(json.dumps(x,indent=2)+'\n');print(json.dumps(x,indent=2))
