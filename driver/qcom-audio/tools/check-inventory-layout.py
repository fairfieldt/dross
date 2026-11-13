#!/usr/bin/env python3
"""Compile exact R11 SMEM structs and compare capture/parser metadata layout.

Public source inputs are pinned by wcn3990/SMEM-OWNER-UPSTREAM.json. This
executes a host C layout oracle only; there are no target memory accesses.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
pin = next(i for i in json.loads((root / 'driver/wcn3990/SMEM-OWNER-UPSTREAM.json').read_text())
           if i['path'] == 'drivers/soc/qcom/msm_smem.c')
raw = (a.reference / pin['path']).read_bytes()
assert len(raw) == pin['bytes'] and hashlib.sha256(raw).hexdigest() == pin['sha256']
r11 = raw.decode()
generic = (root / 'driver/wcn3990/src/smem.rs').read_text()
capture = (root / 'dross/kernel/src/platform/aarch64/qcom_adsp_inventory_model.rs').read_text()
# Check the handwritten capture expressions against the actual shared parser,
# then against independently compiled original C structure sizes/offsetof.
for expression in ['at + 32 + n * 48', 'u32at(self.view, at + 8)',
                   'u32at(self.view, p + 4)', 'u16at(self.view, p + 12)',
                   'u16at(self.view, p + 14)', 'u32at(self.view, p + 16)']:
    assert expression in generic, expression
for expression in ['footer + 32 + index * 48', 'word(data, footer + 8)',
                   'word(data, at + 4)', 'half(data, at + 12)',
                   'half(data, at + 14)', 'c.read(io, part.offset, 32)',
                   'word(&c.data, part.offset + 12)', 'word(&c.data, part.offset + 16)',
                   'self.read(io, at, 16)', '(16usize + part.cacheline - 1) & !(part.cacheline - 1)']:
    assert expression in capture, expression
code = '#include <stdint.h>\n#include <stddef.h>\n#include <stdio.h>\n'
code += re.search(r'^#define SMEM_TOC_MAX_EXCLUSIONS .*$', r11, re.M)[0] + '\n'
for name in ['smem_toc_entry', 'smem_toc', 'smem_partition_header', 'smem_partition_allocation_header']:
    code += re.search(r'struct ' + name + r' \{.*?\n\};', r11, re.S)[0] + '\n'
checks = [('toc_header', 'sizeof(struct smem_toc)', 32),
          ('toc_entry', 'sizeof(struct smem_toc_entry)', 48),
          ('toc_count', 'offsetof(struct smem_toc,num_entries)', 8),
          ('entry_offset', 'offsetof(struct smem_toc_entry,offset)', 0),
          ('entry_size', 'offsetof(struct smem_toc_entry,size)', 4),
          ('entry_flags', 'offsetof(struct smem_toc_entry,flags)', 8),
          ('entry_host0', 'offsetof(struct smem_toc_entry,host0)', 12),
          ('entry_host1', 'offsetof(struct smem_toc_entry,host1)', 14),
          ('entry_cacheline', 'offsetof(struct smem_toc_entry,size_cacheline)', 16),
          ('partition_header', 'sizeof(struct smem_partition_header)', 32),
          ('partition_low', 'offsetof(struct smem_partition_header,offset_free_uncached)', 12),
          ('partition_high', 'offsetof(struct smem_partition_header,offset_free_cached)', 16),
          ('allocation_header', 'sizeof(struct smem_partition_allocation_header)', 16),
          ('allocation_size', 'offsetof(struct smem_partition_allocation_header,size)', 4),
          ('allocation_data_padding', 'offsetof(struct smem_partition_allocation_header,padding_data)', 8),
          ('allocation_header_padding', 'offsetof(struct smem_partition_allocation_header,padding_hdr)', 10)]
code += 'int main(void) {\n'
for name, expression, expected in checks:
    code += f'_Static_assert({expression} == {expected}, "{name}");\n'
    code += f'printf("{name}=%zu\\n", (size_t)({expression}));\n'
code += 'return 0; }\n'
(out / 'layout.c').write_text(code)
subprocess.run(['cc', '-std=c11', '-O2', str(out / 'layout.c'), '-o', str(out / 'layout')], check=True)
subprocess.run([str(out / 'layout')], check=True)
record = {'pass': True, 'source': pin,
          'scope': 'Actual original R11 sizeof/offsetof, plus exact capture/shared-parser expression checks. No target reads or predicates changed.',
          'layout': {name: expected for name, _, expected in checks},
          'source_sha256': {str(path.relative_to(root)): hashlib.sha256(path.read_bytes()).hexdigest()
                            for path in [root / 'driver/wcn3990/src/smem.rs',
                                         root / 'dross/kernel/src/platform/aarch64/qcom_adsp_inventory_model.rs']}}
(out / 'validation.json').write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps(record, indent=2))
