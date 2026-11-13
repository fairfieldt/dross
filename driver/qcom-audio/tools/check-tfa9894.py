#!/usr/bin/env python3
"""Compare every TFA9894 register write in src/tfa9894.rs with the stock OnePlus sources and the 6T's own container.

The rev 0x1a94 init table and unlock keys must equal tfa9894_specific (tfa_init.c); every field id must equal
tfa9894_tfafieldnames.h; the device bitfields must equal the container's device list, in order; the bypass
bitfields must equal the container's dsp_bypass_P profile up to its default section, less exactly DCA=1, AMPE=1
and MTPEX=1 (see the module comment); the start-up and stop orders must be the ones tfa98xx_init,
tfa_dev_set_state and tfa98xx_powerdown use; the reset pulse and polarity must be tfa98xx.c's. The output cap:
the only speaker gain is the container's device value, and no write list holds DCA or CFE=1. Host only; no
hardware.

Usage: check-tfa9894.py --reference target/phone-audio/reference --container results/.../tfa98xx.cnt --out DIR
(fetch the references with tools/fetch-references.py first).
"""
import argparse, hashlib, json, re, struct
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--container', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
root = Path(__file__).resolve().parents[3]
crate = root / 'driver/qcom-audio'
pins = json.loads((crate / 'PROVENANCE.json').read_text())
# The 6T's own /vendor/etc/firmware/tfa98xx.cnt, OxygenOS 11.1.2.2 (results/oneplus-6t/port-20261112/audio/tfa98xx.cnt.txt).
CONTAINER_SHA256 = '43df73e9bd78efa1f78d3d171d9f5aff561e04281d642ac0b162ec6bba36b7a7'


def pinned(tree, path):
    f = a.reference / tree / path
    want = {x['path']: x['sha256'] for x in pins[tree]['files']}[path]
    assert hashlib.sha256(f.read_bytes()).hexdigest() == want, f'{tree}/{path} digest'
    return f.read_text(errors='replace')


def body(source, signature):
    start = source.index(signature)
    at = source.index('{', start)
    end, depth = at + 1, 1
    while depth:
        depth += (source[end] == '{') - (source[end] == '}')
        end += 1
    return source[at:end]


codecs = 'sound/soc/codecs/'
init_c = pinned('platform', codecs + 'tfa_init.c')
dsp_c = pinned('platform', codecs + 'tfa_dsp.c')
drv_c = pinned('platform', codecs + 'tfa98xx.c')
names_h = pinned('platform', codecs + 'tfa9894_tfafieldnames.h')
pinned('platform', codecs + 'tfa98xx_parameters.h')
pinned('platform', codecs + 'tfa_container.c')
rs = (crate / 'src/tfa9894.rs').read_text()
num = lambda s: int(s, 0)

# Field ids.
header = {m[1]: num(m[2]) for m in re.finditer(r'TFA9894_BF_(\w+)\s*=\s*(0x[0-9a-fA-F]+)', names_h)}
consts = {m[1]: num(m[2]) for m in re.finditer(r'pub const (\w+): Field = Field\((0x[0-9a-f]+)\);', rs)}
for name, value in consts.items():
    assert header[name] == value, (name, hex(value))


def rows(name):
    text = rs[rs.index(f'pub const {name}:'):]
    text = text[:text.index('];')]
    out_rows = []
    for m in re.finditer(r'\((?:Field\((0x[0-9a-f]+)\)|(\w+)), (\w+)\),(?:\s*// (\w+))?', text):
        field = num(m[1]) if m[1] else consts[m[2]]
        value = num(m[3]) if m[3][0].isdigit() else {'SPEAKER_GAIN': num(re.search(r'pub const SPEAKER_GAIN: u16 = (\d+);', rs)[1])}[m[3]]
        label = m[4] or m[2]
        assert header[label] == field, (name, label, hex(field))
        out_rows.append((label, field, value))
    return out_rows


device_rs, bypass_rs = rows('DEVICE'), rows('BYPASS')

# tfa9894_specific: keys, then the rev 0x1a94 block.
spec = body(init_c, 'static enum Tfa98xx_Error tfa9894_specific(')
assert re.search(r'reg_write\(tfa, 0x0F, 0x5A6B\);\s*error = reg_read\(tfa, 0xFB, &value\);\s*xor = value \^ 0x005A;\s*'
                 r'error = reg_write\(tfa, 0xA0, xor\);', spec)
assert re.search(r'pub const KEY: \(u8, u16\) = \(0x0f, 0x5a6b\);', rs) and 'KEY_SOURCE: u8 = 0xfb' in rs
assert 'KEY_TARGET: u8 = 0xa0' in rs and 'KEY_XOR: u16 = 0x005a' in rs
block = spec[spec.index('tfa->rev == 0x1a94'):spec.index('tfa->rev == 0x2a94')]
stock_table = [(num(r), num(v)) for r, v in re.findall(r'reg_write\(tfa, (0x[0-9a-f]+), (0x[0-9a-f]+)\);', block)]
rs_table = [(num(r), num(v)) for r, v in re.findall(r'\((0x[0-9a-f]{2}), (0x[0-9a-f]{4})\)',
                                                    rs[rs.index('pub const INIT_1A94'):rs.index('];', rs.index('pub const INIT_1A94'))])]
assert rs_table == stock_table and len(stock_table) == 15, (rs_table, stock_table)

# tfa98xx_init: I2CR written whole, DSP reset, then the device's init.
init = body(dsp_c, 'enum Tfa98xx_Error tfa98xx_init(struct tfa_device *tfa)')
assert re.search(r'TFA_SET_BF_VALUE\(tfa, I2CR, 1, &value\);\s*TFA_WRITE_REG\(tfa, I2CR, value\);\s*'
                 r'/\*[^*]*\*/\s*tfa98xx_dsp_reset\(tfa, 1\);', init.replace('\t', ' '), re.S)
assert header['I2CR'] == 0x0010 and 'pub const I2C_RESET: (u8, u16) = (0x00, 0x0002);' in rs
assert 'TFA_SET_BF_VOLATILE(tfa, RST, (uint16_t)state);' in init_c
startup = body(dsp_c, 'enum Tfa98xx_Error tfaRunStartup(struct tfa_device *tfa, int profile)')
order = [startup.index(s) for s in ['audfs = TFA_GET_BF(tfa, AUDFS);', 'err = tfa98xx_init(tfa);', 'TFA_SET_BF(tfa, AUDFS, audfs);',
                                     'TFA_SET_BF(tfa, FRACTDEL, fractdel);', 'tfaContWriteRegsDev(tfa);', 'tfaContWriteRegsProf(tfa, profile);',
                                     'TFA_STATE_INIT_CF']]
assert order == sorted(order)
prep = body(rs, 'pub fn prepare_bypass(bus: &mut impl I2c) -> Result<u16>')
mine = [prep.index(s) for s in ['read(bus, AUDFS.register())', 'write(bus, I2C_RESET.0, I2C_RESET.1)', 'set(bus, RST, 1)',
                                'write(bus, KEY.0, KEY.1)', 'for (register, value) in INIT_1A94', 'set(bus, AUDFS,', 'set(bus, FRACTDEL,',
                                'DEVICE.iter().chain(BYPASS.iter())']]
assert mine == sorted(mine)

# INIT_CF then OPERATING, and the stop.
state = body(dsp_c, 'enum tfa_error tfa_dev_set_state(')
init_cf = state[state.index('case TFA_STATE_INIT_CF:'):state.index('case TFA_STATE_INIT_FW:')]
assert [init_cf.index(s) for s in ['SBSL, 0', 'MANSCONF, 1', 'PWDN, 0', 'tfa98xx_dsp_system_stable']] == sorted(
    init_cf.index(s) for s in ['SBSL, 0', 'MANSCONF, 1', 'PWDN, 0', 'tfa98xx_dsp_system_stable'])
assert 'int loop = 50' in state
operating = state[state.index('case TFA_STATE_OPERATING:'):state.index('case TFA_STATE_FAULT:')]
assert [operating.index(s) for s in ['PWDN, 0', 'MANSCONF, 1', 'SBSL, 1']] == sorted(operating.index(s) for s in ['PWDN, 0', 'MANSCONF, 1', 'SBSL, 1'])
assert 'tfa_get_bf(tfa, TFA9894_BF_CLKS) == 1' in init_c
start = body(dsp_c, 'enum tfa_error tfa_dev_start(')
assert start.index('tfa98xx_set_osc_powerdown(tfa, 0);') < start.index('TFA_STATE_OPERATING | TFA_STATE_MUTE')
assert 'return -tfa_set_bf(tfa, TFA9894_BF_MANAOOSC, (uint16_t)state);' in init_c
enable = body(rs, 'pub fn enable(bus: &mut impl I2c) -> Result<Running>')
seq = ['set(bus, SBSL, 0)', 'set(bus, MANSCONF, 1)', 'set(bus, PWDN, 0)', 'get(bus, CLKS)', 'set(bus, MANAOOSC, 0)',
       'set(bus, SBSL, 1)', 'set(bus, AMPE, 1)']
assert [enable.index(s) for s in seq] == sorted(enable.index(s) for s in seq)
assert 'const CLOCK_POLLS: u32 = 51;' in rs
stop = body(dsp_c, 'enum tfa_error tfa_dev_stop(struct tfa_device *tfa)')
assert stop.index('tfa98xx_set_osc_powerdown(tfa, 1);') < stop.index('tfa98xx_powerdown(tfa, 1);')
power = body(dsp_c, 'enum Tfa98xx_Error tfa98xx_powerdown(struct tfa_device *tfa, int powerdown)')
assert power.index('TFA_SET_BF(tfa, PWDN, (uint16_t)powerdown);') < power.index('TFA_SET_BF_VOLATILE(tfa, AMPE, 0);')
disable = body(rs, 'pub fn disable(bus: &mut impl I2c) -> Result<()>')
assert all(s in disable for s in ['set(bus, AMPE, 0)', 'set(bus, PWDN, 1)', 'set(bus, MANAOOSC, 1)'])

# Reset pulse and polarity.
reset = body(drv_c, 'static int tfa98xx_ext_reset(struct tfa98xx *tfa98xx)')
assert re.search(r'gpio_set_value_cansleep\(tfa98xx->reset_gpio, reset\);\s*mdelay\(1\);\s*'
                 r'gpio_set_value_cansleep\(tfa98xx->reset_gpio, !reset\);\s*mdelay\(1\);', reset)
assert re.search(r'if \(ret < 0\)\s*tfa98xx->reset_polarity = HIGH;', drv_c)
assert 'GPIOF_OUT_INIT_LOW, "TFA98XX_RST"' in drv_c
assert 'case 0x94: /* tfa9894 */' in drv_c and 'regmap_read(tfa98xx->regmap, 0x03, &reg)' in drv_c

# The container.
cnt = a.container.read_bytes()
assert hashlib.sha256(cnt).hexdigest() == CONTAINER_SHA256
ndev, nprof = struct.unpack_from('<HH', cnt, 0x28)
assert cnt[:6] == b'PM3_01' and ndev == 1
desc = lambda o: (struct.unpack_from('<I', cnt, o)[0] & 0xffffff, struct.unpack_from('<I', cnt, o)[0] >> 24)
BITFIELD, PROFILE, DEFAULT, STRING = 16, 1, 17, 3
dev, _ = desc(0x2e)
length, bus, address = struct.unpack_from('<BBB', cnt, dev)
assert (bus, address) == (0, 0x34)
items = [desc(dev + 12 + 4 * i) for i in range(length)]
by_id = {v: k for k, v in header.items()}
device_cnt = []
for o, t in items:
    if t != BITFIELD:
        break
    value, field = struct.unpack_from('<HH', cnt, o)
    device_cnt.append((by_id[field], field, value))
assert device_cnt == device_rs, (device_cnt, device_rs)
profiles = {}
for o, t in items:
    if t != PROFILE:
        continue
    plen = struct.unpack_from('<I', cnt, o)[0] & 0xff
    name_o, _ = desc(o + 4)
    name = cnt[name_o:cnt.index(b'\0', name_o)].decode()
    fields = []
    for j in range(plen - 1):
        jo, jt = desc(o + 8 + 4 * j)
        if jt == DEFAULT:
            break
        if jt == BITFIELD:
            value, field = struct.unpack_from('<HH', cnt, jo)
            fields.append((by_id[field], field, value))
    profiles[name] = fields
withheld = [('DCA', 0x0040, 1), ('AMPE', 0x0030, 1), ('MTPEX', 0xf010, 1)]
assert [f for f in profiles['dsp_bypass_P'] if f not in withheld] == bypass_rs, (profiles['dsp_bypass_P'], bypass_rs)
assert all(w in profiles['dsp_bypass_P'] for w in withheld)

# The cap.
gain = num(re.search(r'pub const SPEAKER_GAIN: u16 = (\d+);', rs)[1])
assert ('TDMSPKG', 0x5743, gain) in device_cnt
assert (dict(stock_table)[0x57] >> 4) & 0xf == gain
run = rs[rs.index('const RUN:'):rs.index(';', rs.index('const RUN:'))]
assert 'DCA' not in run and 'CFE' not in run and all(f[0] not in ('DCA', 'CFE', 'TDMSPKG') or (f[0], f[2]) in (('CFE', 0), ('TDMSPKG', gain))
                                                       for f in device_rs + bypass_rs)
assert re.search(r'\(0x00, 0x([0-9a-f]{4})\)', rs[rs.index('INIT_1A94'):]) and (dict(stock_table)[0x00] >> 4) & 1 == 0  # table: DCA 0

report = {'scope': __doc__.split('\n')[0], 'result': 'PASS', 'init_table_rows': len(stock_table), 'device_bitfields': len(device_cnt),
          'bypass_bitfields': len(bypass_rs), 'withheld_from_dsp_bypass_P': [w[0] for w in withheld],
          'profiles': sorted(profiles), 'speaker_gain_code': gain, 'boost': 'off (DCA never written)',
          'source_sha256': {str(q.relative_to(root)): hashlib.sha256(q.read_bytes()).hexdigest()
                            for q in [crate / 'src/tfa9894.rs', crate / 'src/speaker_bus.rs', Path(__file__).resolve()]},
          'container_sha256': CONTAINER_SHA256, 'hardware_operations': 0}
(out / 'report.json').write_text(json.dumps(report, indent=1) + '\n')
print(json.dumps(report, indent=1))
