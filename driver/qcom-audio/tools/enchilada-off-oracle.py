#!/usr/bin/env python3
"""Compare the entire off-check plan with pinned Linux v6.12 register definitions."""
import hashlib
import re
import sys
from pathlib import Path

header, codec = (Path(arg).read_bytes() for arg in sys.argv[1:])
if (hashlib.sha256(header).hexdigest(), hashlib.sha256(codec).hexdigest()) != (
        '591af760ca1d92d562bc89736cee5d047e3b4054acddf7de070640eccfaa3ef8',
        '406523b23fdd6025ec6d1d9aa474a59085b5481ae958cc5043f8ebd72585d432'):
    sys.exit('not the pinned v6.12 registers.h and wcd934x.c')
h, c = header.decode(), codec.decode()

def register(name):
    return int(re.search(r'^#define WCD934X_' + name + r'\s+(0x[\da-f]+)$', h, re.M)[1], 16)

expected = []
if not re.search(r'#define WCD934X_ANA_MICB_EN_MASK\s+GENMASK\(7, 6\)', h):
    sys.exit('bias mask mismatch')
for i in range(1, 5):
    expected.append((register(f'ANA_MICB{i}'), 0xc0))
for prefix, pattern, nums in [('ANA_AMIC{}', 'ADC{}', range(1, 5)),
                              ('CDC_TX{}_TX_PATH_CTL', 'ADC MUX{}', range(9))]:
    for i in nums:
        reg = prefix.format(i)
        shift = re.search(r'\("' + pattern.format(i) + r'", (?:NULL, )?WCD934X_' + reg + r', (\d+), 0,', c)[1]
        expected.append((register(reg), 1 << int(shift)))
for i in range(3):
    expected.append((register(f'CPE_SS_DMIC{i}_CTL'), int(re.search(r'u8\s+dmic_clk_en = (0x\w+);', c)[1], 16)))
s = (Path(__file__).resolve().parents[1] / 'src/enchilada_off.rs').read_text().split('pub const PLAN:', 1)[1].split('];', 1)[0]
actual = [(int(a, 16), int(b, 16)) for a, b in re.findall(r'\((0x\w+), (0x\w+)\)', s)]
if actual != expected:
    sys.exit(f'wrong read plan: {actual} != {expected}')
print('PASS: all 20 configuration register addresses, masks and ordering match the pinned reference')
