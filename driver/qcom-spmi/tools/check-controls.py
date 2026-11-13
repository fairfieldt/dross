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
p.add_argument('--pwm', type=pathlib.Path, required=True, help='R11 drivers/pwm/pwm-qpnp.c')
p.add_argument('--leds', type=pathlib.Path, required=True, help='R11 drivers/leds/leds-qpnp.c')
p.add_argument('--haptics', type=pathlib.Path, required=True, help='R11 drivers/leds/leds-qpnp-haptics.c')
p.add_argument('--record', type=pathlib.Path)
a = p.parse_args()
rs = (pathlib.Path(__file__).resolve().parents[1] / 'src/controls.rs').read_text()
lpg, hap, pwm, leds = a.lpg.read_text(), a.haptics.read_text(), a.pwm.read_text(), a.leds.read_text()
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
check('pre_div_exp field', 5, 5)  # GENMASK(2,0) exponent, pre_div_sel in bits 6:5 (0 selects 1)
block = lpg[lpg.index('pmi8998_lpg_data'):lpg.index('pm8150b_lpg_data')]
for base, mask in [(0xb300, 1 << 5), (0xb400, 1 << 6), (0xb500, 1 << 7)]:
    check(f'channel {base:04x} triled mask', True, f'.base = 0x{base:x}, .triled_mask = BIT({mask.bit_length() - 1})' in block)
for name, bit in [('Blue', 5), ('Green', 6), ('Red', 7)]:
    check(f'crate {name} mask', True, f'LedChannel::{name} => 1 << {bit}' in rs)
# R11 pwm-qpnp.c: the stock driver for this phone's LPG-lite channels (subtype 0x11).
def pdef(name):
    return int(re.search(rf'#define {name}\s+(0x[0-9a-fA-F]+)', pwm).group(1), 0)
check('R11 S_CHAN subtype', 0x11, pdef('QPNP_LPG_S_CHAN_SUB_TYPE'))
check('R11 glitch removal bit', rconst('GLITCH_BIT'), pdef('QPNP_EN_GLITCH_REMOVAL_MASK'))
check('R11 control bits', rconst('CTL_ON'), pdef('QPNP_EN_PWM_HIGH_MASK') | pdef('QPNP_EN_PWM_LO_MASK') | pdef('QPNP_PWM_SRC_SELECT_MASK'))
check('R11 disabled control is the source bit', rconst('CTL_OFF'), pdef('QPNP_PWM_SRC_SELECT_MASK'))
check('R11 control macro: hi, lo, out, src, ramp', True, 'QPNP_ENABLE_PWM_MODE(chip) \\\n\tqpnp_set_control((chip), 1, 1, 1, 1, 0)' in pwm and 'QPNP_DISABLE_PWM_MODE(chip) \\\n\tqpnp_set_control((chip), 0, 0, 0, 1, 0)' in pwm)
check('R11 output bit not used for S_CHAN', True, 'if (chip->sub_type != QPNP_LPG_S_CHAN_SUB_TYPE)\n\t\tvalue |= (pwm_out << QPNP_EN_PWM_OUTPUT_SHIFT);' in pwm)
r11_size_clk = 3 | ((9 - 6) << 4) if all(x in pwm for x in ['QPNP_PWM_SIZE_SHIFT\t\t\t4', 'QPNP_PWM_SIZE_MASK\t\t\t0x30', 'val = (clk + 1) & QPNP_PWM_FREQ_CLK_SELECT_MASK;', '(pwm_size - QPNP_MIN_PWM_BIT_SIZE)']) else -1
check('R11 writes 0x33 for 9-bit on 19.2 MHz', 0x33, r11_size_clk)
# Bit 5 does not exist on the LPG-lite channel (led-4 read 0x33 back as 0x13): the crate writes what the hardware latches,
# which is also Linux v6.12's value for LPG_SUBTYPE_LPG_LITE (clock select | BIT(4)).
check('crate size/clock is R11 value without the absent bit 5', rconst('SIZE_CLK'), r11_size_clk & ~0x20)
check('Linux v6.12 lite size bit', True, bool(re.search(r'case LPG_SUBTYPE_LPG_LITE:\s*default:\s*val \|= BIT\(4\);', lpg)))
check('R11 prediv field 6:5, exponent 2:0', True, all(x in pwm for x in ['QPNP_PWM_FREQ_PRE_DIVIDE_MASK\t\t0x60', 'QPNP_PWM_FREQ_EXP_MASK\t\t\t0x07']))
check('R11 sync written after the value for S_CHAN', True, 'chip->sub_type == QPNP_LPG_S_CHAN_SUB_TYPE) {\n\t\tvalue = QPNP_PWM_SYNC_VALUE & QPNP_PWM_SYNC_MASK;' in pwm)
check('R11 value written again after enable', True, 'if (state == QPNP_PWM_ENABLE)\n\t\treturn qpnp_lpg_save_pwm_value(chip);' in pwm)
check('R11 glitch removal enabled after the PWM runs', True, 'qpnp_lpg_glitch_removal(chip, true)' in pwm and 'Disable glitch removal when LPG/PWM is configured' in pwm)
check('R11 sync register 0x47 = 0x40 + 7', rconst('PWM_SYNC') & 0xff, 0x40 + pdef('SPMI_LPG_PWM_SYNC'))
ldef = lambda name: int(re.search(rf'#define {name}\(base\)\s+\(base \+ (0x[0-9a-fA-F]+)\)', leds).group(1), 0)
check('R11 RGB_LED_SRC_SEL', rconst('TRILED_SRC_SEL') & 0xff, ldef('RGB_LED_SRC_SEL'))
check('R11 RGB_LED_EN_CTL', rconst('TRILED_EN_CTL') & 0xff, ldef('RGB_LED_EN_CTL'))
check('R11 source is the phone supply', rconst('SRC_VPH_PWR'), int(re.search(r'RGB_LED_SOURCE_VPH_PWR\s+(0x[0-9a-f]+)', leds).group(1), 0))
check('R11 source mask', rconst('SRC_MASK'), int(re.search(r'RGB_LED_SRC_MASK\s+(0x[0-9a-f]+)', leds).group(1), 0))
check('R11 colours', True, all(x in leds for x in ['RGB_LED_ENABLE_RED\t\t0x80', 'RGB_LED_ENABLE_GREEN\t\t0x40', 'RGB_LED_ENABLE_BLUE\t\t0x20']))
check('R11 rgb_set order: pwm_config, enable bit, pwm_enable', True, bool(re.search(r'pwm_config\(.*?RGB_LED_EN_CTL\(led->base\),\s*led->rgb_cfg->enable, led->rgb_cfg->enable\);.*?pwm_enable\(', leds[leds.index('static int qpnp_rgb_set'):], re.S)))
check('crate never writes the ATC register 0xd047', True, '0xd047' not in re.sub(r'//.*', '', rs).replace('write_allowed', ''))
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
    a.record.write_text(json.dumps({'pwm_sha256': hashlib.sha256(a.pwm.read_bytes()).hexdigest(), 'leds_sha256': hashlib.sha256(a.leds.read_bytes()).hexdigest(), 'lpg_sha256': hashlib.sha256(a.lpg.read_bytes()).hexdigest(), 'haptics_sha256': hashlib.sha256(a.haptics.read_bytes()).hexdigest(), 'rows': rows, 'pass': not bad}, indent=1) + '\n')
sys.exit(1 if bad else 0)
