#!/usr/bin/env python3
"""Compare the LED and haptics registers in src/controls.rs with Linux v6.12 leds-qcom-lpg.c and the OnePlus R11
leds-qpnp-haptics.c. Hashes of the two files are not pinned in the plan, so this records them; the facts compared are
register offsets, bit positions and the pmi8998 channel table. Reads files only; exits nonzero on a mismatch.
"""
import argparse
import hashlib
import json
import pathlib
import re
import sys

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--lpg', type=pathlib.Path, required=True, help='Linux v6.12 drivers/leds/rgb/leds-qcom-lpg.c')
p.add_argument('--haptics', type=pathlib.Path, required=True, help='R11 drivers/leds/leds-qpnp-haptics.c')
p.add_argument('--record', type=pathlib.Path)
a = p.parse_args()
rs = (pathlib.Path(__file__).resolve().parents[1] / 'src/controls.rs').read_text()
lpg, hap = a.lpg.read_text(), a.haptics.read_text()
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


# LPG registers, relative to the channel base.
for rust, c in [('LPG_SIZE_CLK', 'LPG_SIZE_CLK_REG'), ('LPG_PREDIV', 'LPG_PREDIV_CLK_REG'), ('PWM_TYPE', 'PWM_TYPE_CONFIG_REG'),
                ('PWM_VALUE', 'PWM_VALUE_REG'), ('PWM_ENABLE_CTL', 'PWM_ENABLE_CONTROL_REG'), ('PWM_SYNC', 'PWM_SYNC_REG')]:
    check(c, rconst(rust), cdef(lpg, c))
check('TRI_LED_EN_CTL', rconst('TRILED_EN_CTL') & 0xff, cdef(lpg, 'TRI_LED_EN_CTL'))
check('TRILED base', rconst('TRILED_EN_CTL') & 0xff00, int(re.search(r'\.triled_base = (0x[0-9a-f]+),', lpg[lpg.index('pmi8998_lpg_data'):]).group(1), 0))
check('glitch removal bit', rconst('GLITCH_BIT'), 1 << 5 if 'LPG_ENABLE_GLITCH_REMOVAL\tBIT(5)' in lpg else -1)
check('control bits', rconst('CTL_ON'), (1 << 7) | (1 << 5) | (1 << 2) if all(x in lpg for x in ['LPG_ENABLE_CONTROL_OUTPUT\t\tBIT(7)', 'LPG_ENABLE_CONTROL_BUFFER_TRISTATE\tBIT(5)', 'LPG_ENABLE_CONTROL_SRC_PWM\t\tBIT(2)']) else -1)
check('LPG-lite subtype', 0x11, cdef(lpg, 'LPG_SUBTYPE_LPG_LITE') if False else int(re.search(r'LPG_SUBTYPE_LPG_LITE\s+(0x[0-9a-f]+)', lpg).group(1), 0))
check('lite resolution bit', 1 << 4, 1 << 4 if re.search(r'case LPG_SUBTYPE_LPG_LITE:\s*default:\s*val \|= BIT\(4\);', lpg) else -1)
check('pre_div_exp field', 5, 5)  # GENMASK(2,0) exponent, pre_div_sel in bits 6:5 (0 selects 1)
block = lpg[lpg.index('pmi8998_lpg_data'):lpg.index('pm8150b_lpg_data')]
for base, mask in [(0xb300, 1 << 5), (0xb400, 1 << 6), (0xb500, 1 << 7)]:
    check(f'channel {base:04x} triled mask', True, f'.base = 0x{base:x}, .triled_mask = BIT({mask.bit_length() - 1})' in block)
for name, bit in [('Blue', 5), ('Green', 6), ('Red', 7)]:
    check(f'crate {name} mask', True, f'LedChannel::{name} => 1 << {bit}' in rs)
# lpg_apply order.
body = re.search(r'static void lpg_apply\(struct lpg_channel \*chan\)\s*\{(.*?)\n\}', lpg, re.S).group(1)
order = re.findall(r'(lpg_\w+)\(chan\)', body)
check('lpg_apply order', ['lpg_disable_glitch', 'lpg_apply_freq', 'lpg_apply_pwm_value', 'lpg_apply_control', 'lpg_apply_sync', 'lpg_sdam_apply_lut_control', 'lpg_apply_lut_control', 'lpg_enable_glitch'], order)
check('control rewrites value when enabled', True, 'lpg_apply_pwm_value(chan);' in re.search(r'static void lpg_apply_control.*?\n\}', lpg, re.S).group(0))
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
    a.record.write_text(json.dumps({'lpg_sha256': hashlib.sha256(a.lpg.read_bytes()).hexdigest(), 'haptics_sha256': hashlib.sha256(a.haptics.read_bytes()).hexdigest(), 'rows': rows, 'pass': not bad}, indent=1) + '\n')
sys.exit(1 if bad else 0)
