#!/usr/bin/env python3
"""CPU-only pinned C/Rust CR4 decoder comparison. All outputs in own target.
Fetches public immutable source; no hardware, private firmware or calibration.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import re
import subprocess
import urllib.request

ROOT = Path(__file__).resolve().parents[3]
CRATE = ROOT / 'driver/apple-wifi'
PIN = 'fc0a069587a6588426d9d9a87b6ad45389ef629d'
SOURCES = {
    'chip.c': 'c9de47e55be3e45e5c26c8bf94d8b40f498266aaa63e6f0d289ce6aa67a4fdde',
    'pcie.c': 'd22ce7f21610d6e23834e1de1dec948065025d77fbaa85a4df8ccef528633c94',
}


def run(cmd, **kw):
    return subprocess.run(cmd, check=True, capture_output=True, **kw).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, default=ROOT / 'target/wifi-ram/differential')
    args = parser.parse_args()
    out = args.output.resolve()
    if not out.is_relative_to(ROOT / 'target'):
        raise ValueError('generated source and binaries must stay in this checkout target/')
    out.mkdir(parents=True, exist_ok=True)
    refs = {}
    for name, expected in SOURCES.items():
        url = f'https://raw.githubusercontent.com/aurora-silicon/linux/{PIN}/drivers/net/wireless/broadcom/brcm80211/brcmfmac/{name}'
        path = out / name
        data = path.read_bytes() if path.exists() else urllib.request.urlopen(url, timeout=30).read()
        assert hashlib.sha256(data).hexdigest() == expected
        path.write_bytes(data)
        refs[name] = {'url': url, 'sha256': expected}
    source = (out / 'chip.c').read_text()
    defines = '\n'.join(line for line in source.splitlines() if re.match(r'#define\s+(ARMCR4_|BRCMF_CHIP_MAX_MEMSIZE)', line))
    start = source.index('static u32 brcmf_chip_tcm_ramsize(')
    end = source.index('\nstatic u32 brcmf_chip_tcm_rambase', start)
    body = source[start:end]
    start = source.index('\tif (!ci->pub.ramsize) {', source.index('int brcmf_chip_get_raminfo'))
    end = source.index('\nstatic u32 brcmf_chip_dmp_get_desc', start)
    constraints = source[start:end]  # actual zero/max constraints and closing brace
    shim = r'''
#include <stdint.h>
#include <stdio.h>
#include <errno.h>
#include <assert.h>
typedef uint32_t u32;
#define brcmf_err(...) ((void)0)
struct brcmf_core_priv { int unused; };
static u32 cap, seed, selected;
static u32 brcmf_chip_core_read32(struct brcmf_core_priv *c, u32 reg) {
    u32 value;
    if (reg == 4) value = cap;
    else { assert(reg == 0x44); value = seed + selected * 37; }
    printf("R %08x %08x\n", 0x18030000 + reg, value); return value;
}
static void brcmf_chip_core_write32(struct brcmf_core_priv *c, u32 reg, u32 value) {
    assert(reg == 0x40); assert(value < 30); selected = value;
    printf("W %08x %08x\n", 0x18030000 + reg, value);
}
'''
    constraint_header = '\nstatic int valid(u32 size) {\n struct { struct { u32 ramsize; } pub; } obj = {{size}}, *ci = &obj;\n'
    main_c = r'''
int main(void) {
    struct brcmf_core_priv core = {0};
    while (scanf("%u %u", &cap, &seed) == 2) {
        u32 size = brcmf_chip_tcm_ramsize(&core);
        printf("SIZE %u ACCEPT %d\n", size, valid(size) == 0);
    }
}
'''
    fixture = out / 'fixture.c'
    fixture.write_text(shim + defines + '\n' + body + constraint_header + constraints + main_c)
    run(['cc', '-std=c11', '-Wall', '-Wextra', '-Wno-unused-parameter', str(fixture), '-o', str(out / 'c-decoder')])
    cargo = out / 'cargo'
    build = subprocess.run(['cargo', 'build', '--manifest-path', str(CRATE / 'Cargo.toml'), '--target-dir', str(cargo), '--example', 'ram-vectors'], capture_output=True)
    (out / 'rust-build.log').write_bytes(build.stdout + build.stderr)
    build.check_returncode()
    rng = random.Random(4387)
    vectors = [(cap, seed) for cap in range(256) for seed in (0, 127, 0x200, 0x27f, 0xffffffff)]
    vectors += [(rng.getrandbits(32), rng.getrandbits(32)) for _ in range(1024)]
    data = ''.join(f'{cap} {seed}\n' for cap, seed in vectors).encode()
    c = run([str(out / 'c-decoder')], input=data)
    rust = run([str(cargo / 'debug/examples/ram-vectors')], input=data)
    (out / 'c-trace.log').write_bytes(c)
    (out / 'rust-trace.log').write_bytes(rust)
    assert c == rust, 'decoder / selector trace / zero and maximum constraints differ'
    receipt = {'scope': 'modeled CPU vectors only; no hallow RAM measurement', 'pin': PIN,
               'sources': refs, 'vectors': len(vectors), 'trace_sha256': hashlib.sha256(c).hexdigest(),
               'unmodified_functions': ['brcmf_chip_tcm_ramsize'],
               'unmodified_constraints': 'brcmf_chip_get_raminfo zero and BRCMF_CHIP_MAX_MEMSIZE tail',
               'result': 'PASS'}
    (out / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')
    print(json.dumps(receipt))

if __name__ == '__main__':
    main()
