#!/usr/bin/env python3
"""Compile/disassemble the actual PAS1 instruction body; no secure call runs."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--objdump', type=Path, default=Path('/opt/homebrew/Cellar/llvm/20.1.8/bin/llvm-objdump'))
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
path = root/'dross/kernel/src/platform/aarch64/qcom_adsp_prepare_backend.rs'
raw = path.read_text()
start = raw.index('fn invoke(mut r: [u64; 8]) -> Response {')
end, depth = raw.index('{', start)+1, 1
while depth:
    depth += (raw[end]=='{')-(raw[end]=='}')
    end += 1
body = raw[start:end]
# Emit a public symbol to retain the otherwise private instruction body in an
# object even though this CPU audit's entry never grants native ownership.
source = '#![no_std]\n#[allow(dead_code)]\n#[path='+json.dumps(str(root/'driver/qcom-audio/src/pas_prepare.rs'))+']mod fixed;\nuse fixed::Response;\n#[unsafe(no_mangle)]\npub '+body+'\n'
(out/'context.rs').write_text(source)
command = ['rustc','--edition=2024','--crate-type=lib','--target','aarch64-unknown-none-softfloat','-C','opt-level=2','--emit=obj',str(out/'context.rs'),'-o',str(out/'context.o')]
subprocess.run(command,check=True)
disassembly = subprocess.check_output([str(a.objdump),'-d','--demangle',str(out/'context.o')],text=True)
(out/'context-disassembly.txt').write_text(disassembly)
patterns = [r'\bmrs\s+x\d+, DAIF\b',r'\bmsr\s+DAIFClr, #0x3\b',r'\bisb\b',r'\bsmc\s+#0\b',r'\bmsr\s+DAIF, x\d+\b',r'\bisb\b']
offset = 0
matched = []
for pattern in patterns:
    m = re.search(pattern,disassembly[offset:],re.I)
    assert m, (pattern,disassembly)
    matched.append(m.group(0))
    offset += m.end()
assert len(re.findall(r'\bsmc\s+#0\b',disassembly,re.I)) == 1
session = (root/'dross/kernel/src/platform/aarch64/qcom_adsp_prepare.rs').read_text()
assert 'inner: UnsafeCell<Inner>' in session and 'compare_exchange(false, true' in session
assert 'self.inner.lock()' not in session and 'sched::preemption_window();' not in raw
record = {'pass':True,'scope':__doc__,'compiler_command':command,
          'actual_body_sha256':hashlib.sha256(body.encode()).hexdigest(),
          'backend_sha256':hashlib.sha256(raw.encode()).hexdigest(),
          'session_sha256':hashlib.sha256(session.encode()).hexdigest(),
          'ordered_instructions':matched,
          'source_contract':'Pinned original R11 scm_call2 requires pre-emptible context. This actual body saves exactDAIF, unmasksIRQ/FIQ, issuesoneSMC and restores exactDAIF. Exclusive pinned transaction usesCAS and returnsBusy tocontenders, notspinlock.',
          'limits':'Actual opcode order only; CPU fixture/compiled object do not prove live interrupt delivery, secure shutdown or reset cause. No SMC executes.'}
(out/'audit.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
