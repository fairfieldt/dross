#!/usr/bin/env python3
"""Compile actual pinned Linux sizing functions and compare production Rust."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[5]
PROBE_SHA = '419e622d10da74aa0975d91c15ac6b38d9290e2322345306bc64da1a43599188'
REGS_SHA = '51d2a1344da2a56e913e9d69b3b5d90eaaf4fb0bf96e672a5674ea819182c69b'
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
def function(text, name):
    start = text.index(name)
    brace = text.index('{', start)
    depth = 1
    end = brace + 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[start:end]
def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['pci-probe', 'pci-regs', 'work', 'out']:
        parser.add_argument('--'+name, type=Path, required=True)
    a = parser.parse_args()
    work, out = a.work.resolve(), a.out.resolve()
    if not work.is_relative_to(ROOT/'target') or work.exists(): parser.error('--work must be NEW under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts: parser.error('--out must be NEW persistent results/')
    if sha(a.pci_probe) != PROBE_SHA or sha(a.pci_regs) != REGS_SHA: parser.error('provide exact fc0a0695 sources')
    work.mkdir(parents=True);out.mkdir(parents=True)
    text = a.pci_probe.read_text()
    functions = [function(text, n) for n in ['static u64 pci_size(', 'static void __pci_size_bars(']]
    registers = a.pci_regs.read_text()
    defines = []
    for name in ['PCI_ROM_ADDRESS_MASK', 'PCI_BASE_ADDRESS_0', 'PCI_BASE_ADDRESS_MEM_TYPE_64', 'PCI_BASE_ADDRESS_MEM_MASK']:
        found = re.findall(r'^#define\s+'+name+r'\s+[^\n]+', registers, re.M)
        assert len(found) == 1, name
        defines += found
    selected = work/'selected.h';selected.write_text('\n'.join(defines+functions)+'\n')
    here = Path(__file__).resolve().parent
    c_cmd = ['cc','-std=c11','-O2','-Wall','-Wextra','-Werror','-I',str(work),str(here/'fixture.c'),'-o',str(work/'c-check')]
    subprocess.run(c_cmd, check=True)
    c = subprocess.check_output([str(work/'c-check')])
    rust_cmd = ['cargo','run','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--target-dir',str(work/'cargo')]
    with(out/'rust-build.log').open('w')as log:
        result = subprocess.run(rust_cmd, stdout=subprocess.PIPE, stderr=log)
    assert result.returncode == 0
    (out/'c-vectors.log').write_bytes(c);(out/'rust-vectors.log').write_bytes(result.stdout)
    assert c == result.stdout, 'compiled Linux and production Rust differ'
    (out/'result.json').write_text(json.dumps({'scope':'CPU RAM model; no hardware, assignment, decode/BME or DMA','pci_probe_sha256':PROBE_SHA,'pci_regs_sha256':REGS_SHA,'selected_functions_sha256':sha(selected),'fixture_sha256':sha(here/'fixture.c'),'compile_command':c_cmd,'rust_command':rust_cmd,'source_dword_write_vectors':8,'mask_restore_vectors':4,'canonical_64bit_geometry_vectors':60,'exact_c_rust_match':True},indent=2)+'\n')
    print('PASS actual pinned PCI sizing order, restores and60 BAR geometries')
if __name__ == '__main__': main()
