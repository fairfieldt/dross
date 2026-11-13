#!/usr/bin/env python3
"""Compare the haptics registers in src/controls.rs with the OnePlus R11 leds-qpnp-haptics.c. The file's hash is recorded;
the facts compared are register offsets, bit positions and the buffer-mode fields. Reads files only; exits nonzero on a mismatch.
"""
import argparse
import hashlib
import json
import pathlib
import re
import sys

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--haptics', type=pathlib.Path, required=True, help='R11 drivers/leds/leds-qpnp-haptics.c')
p.add_argument('--record', type=pathlib.Path)
a = p.parse_args()
rs = (pathlib.Path(__file__).resolve().parents[1] / 'src/controls.rs').read_text()
hap = a.haptics.read_text()
rows = []


def check(what, expected, found):
    ok = expected == found
    rows.append({'what': what, 'crate': expected, 'source': found, 'ok': ok})
    if not ok:
        print(f'MISMATCH {what}: crate {expected!r}, source {found!r}')


def rconst(name):
    m = re.search(rf'const {name}: [^=]+= ([^;]+);', rs)
    if not m:
        sys.exit(f'{name} missing in controls.rs')
    expr = m.group(1).strip()
    expr = re.sub(r'\bu\d+\b', '', expr)
    expr = re.sub(r'(?<=\d)_(?=\d)', '', expr)
    return eval(expr, {}, {k: rconst(k) for k in re.findall(r'\b[A-Z][A-Z0-9_]+\b', expr)})


def cdef(src, name):
    m = re.search(rf'#define\s+{name}\s+\(?(0x[0-9a-fA-F]+)\)?', src)
    return int(m.group(1), 0)


# Haptics registers (R11), relative to the block base.
for rust, c in [('HAP_STATUS', 'HAP_STATUS_1_REG\\(chip\\)'), ('HAP_EN_CTL', 'HAP_EN_CTL_REG\\(chip\\)'), ('HAP_CFG1', 'HAP_CFG1_REG\\(chip\\)'),
                ('HAP_SEL', 'HAP_SEL_REG\\(chip\\)'), ('HAP_VMAX', 'HAP_VMAX_CFG_REG\\(chip\\)'), ('HAP_RATE', 'HAP_RATE_CFG1_REG\\(chip\\)'),
                ('HAP_WF_REPEAT', 'HAP_WF_REPEAT_REG\\(chip\\)'), ('HAP_WF_S1', 'HAP_WF_S1_REG\\(chip\\)'), ('HAP_PLAY', 'HAP_PLAY_REG\\(chip\\)')]:
    m = re.search(rf'#define {c}\s+\(chip->base \+ (0x[0-9a-fA-F]+)\)', hap)
    check(c, rconst(rust) & 0xff, int(m.group(1), 0))
check('wave source field 5:4, buffer mode 1', True, 'HAP_WF_SOURCE_MASK\t\tGENMASK(5, 4)' in hap and 'HAP_WF_SOURCE_SHIFT\t\t4' in hap and re.search(r'HAP_DIRECT,\s*HAP_BUFFER', hap) is not None)
check('wave repeat field 6:4', True, 'WF_REPEAT_MASK\t\t\tGENMASK(6, 4)' in hap)
check('vmax field 5:1, step 116 mV, overdrive bit 6', True, all(x in hap for x in ['HAP_VMAX_MASK\t\t\tGENMASK(5, 1)', 'HAP_VMAX_MIN_MV\t\t\t116', 'HAP_VMAX_OVD_BIT\t\tBIT(6)']))
check('stock vmax 2088 mV is code 18', rconst('HAP_VMAX_CODE_MAX'), round(2088 / 116))
check('busy bit 1', True, 'HAP_BUSY_BIT\t\t\tBIT(1)' in hap)
check('enable bit 7, play bit 7', True, 'HAP_EN_BIT\t\t\tBIT(7)' in hap and re.search(r'PLAY_BIT\s+BIT\(7\)', hap) is not None)
check('LRA is act type 0', True, 'HAP_LRA\t\t\t\t0' in hap)
check('sample bits: overdrive 6, sign 7, 8 samples', True, all(x in hap for x in ['HAP_WF_SIGN_BIT\t\t\tBIT(7)', 'HAP_WF_OVD_BIT\t\t\tBIT(6)', 'HAP_WAVE_SAMP_LEN\t\t8']))
check('rate step 5 us, 4255 us stock', 0x353, 4255 // 5 if 'HAP_RATE_CFG_STEP_US\t\t5' in hap else -1)
check('rate code split low byte, high nibble', True, 'val[0] = play_rate & HAP_RATE_CFG1_MASK;' in hap and 'HAP_RATE_CFG2_MASK\t\tGENMASK(3, 0)' in hap)
bad = [r for r in rows if not r['ok']]
print(f'{len(rows) - len(bad)} of {len(rows)} comparisons match')
if a.record:
    if a.record.exists():
        sys.exit('record exists; choose a new name')
    a.record.write_text(json.dumps({'haptics_sha256': hashlib.sha256(a.haptics.read_bytes()).hexdigest(), 'rows': rows, 'pass': not bad}, indent=1) + '\n')
sys.exit(1 if bad else 0)
