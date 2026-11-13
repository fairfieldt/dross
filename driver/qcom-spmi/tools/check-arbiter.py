#!/usr/bin/env python3
"""Compare the qcom-spmi arbiter constants with the pinned OnePlus R11 and Linux v6.12 sources.

Inputs are the two spmi-pmic-arb.c files (fetch them from the commits in PROVENANCE.md); their SHA256 is
checked first. The check parses the numbers out of the C text and out of src/lib.rs, compares them, and exits
nonzero on the first mismatch. It reads files only: no network, no phone.
"""
import argparse
import hashlib
import json
import pathlib
import re
import sys

R11_SHA256 = '3dcf91e2c046211c304f821de010bef7060f0475fbd02d19a9f42a3d6754ee68'
ML_SHA256 = '37913bfb3d7678bbb87f4f4ab6445d1910bd6d1259c7f6a45ce3970a62c7c0f2'

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--r11', type=pathlib.Path, required=True, help='R11 drivers/spmi/spmi-pmic-arb.c')
p.add_argument('--ml', type=pathlib.Path, required=True, help='Linux v6.12 drivers/spmi/spmi-pmic-arb.c')
p.add_argument('--record', type=pathlib.Path, help='write the comparison here as JSON (must not exist)')
a = p.parse_args()
crate = pathlib.Path(__file__).resolve().parents[1] / 'src/lib.rs'
rs = crate.read_text()
sources = {}
for name, path, want in [('r11', a.r11, R11_SHA256), ('ml', a.ml, ML_SHA256)]:
    data = path.read_bytes()
    got = hashlib.sha256(data).hexdigest()
    if got != want:
        sys.exit(f'{name}: SHA256 {got} is not the pinned {want}')
    sources[name] = data.decode()

rows = []


def check(what, expected, found):
    ok = expected == found
    rows.append({'what': what, 'crate_or_plan': expected, 'source': found, 'ok': ok})
    if not ok:
        print(f'MISMATCH {what}: crate/plan {expected!r}, source {found!r}')


def rust_const(name):
    m = re.search(rf'pub const {name}: [^=]+= ([^;]+);', rs)
    if not m:
        sys.exit(f'constant {name} not found in lib.rs')
    return int(m.group(1).replace('_', ''), 0)


def c_define(src, name):
    m = re.search(rf'#define\s+{name}\s+\(?(0x[0-9a-fA-F]+|\d+)\)?', src)
    if not m:
        sys.exit(f'#define {name} not found')
    return int(m.group(1), 0)


def c_enum(src, name):
    m = re.search(rf'\b{name}\s*=\s*(BIT\((\d+)\)|0x[0-9a-fA-F]+|\d+)', src)
    if not m:
        sys.exit(f'enum value {name} not found')
    return 1 << int(m.group(2)) if m.group(2) else int(m.group(1), 0)


def func_body(src, name):
    m = re.search(rf'\b{name}\s*\([^)]*\)\s*\{{(.*?)\n\}}', src, re.S)
    if not m:
        sys.exit(f'function {name} not found')
    return m.group(1)


def norm(s):
    return re.sub(r'\s+', '', s)


for tag in ['r11', 'ml']:
    s = sources[tag]
    check(f'{tag} VERSION_V5_MIN', rust_const('VERSION_V5_MIN'), c_define(s, 'PMIC_ARB_VERSION_V5_MIN'))
    check(f'{tag} MAX_PERIPHS', rust_const('MAX_PERIPHS'), c_define(s, 'PMIC_ARB_MAX_PERIPHS'))
    check(f'{tag} MAX_BYTES', rust_const('MAX_BYTES'), c_define(s, 'PMIC_ARB_MAX_TRANS_BYTES'))
    for rust, c in [('REG_CMD', 'PMIC_ARB_CMD'), ('REG_STATUS', 'PMIC_ARB_STATUS'), ('REG_WDATA0', 'PMIC_ARB_WDATA0'),
                    ('REG_WDATA1', 'PMIC_ARB_WDATA1'), ('REG_RDATA0', 'PMIC_ARB_RDATA0'), ('REG_RDATA1', 'PMIC_ARB_RDATA1')]:
        check(f'{tag} {rust}', rust_const(rust), c_define(s, c))
    for rust, c in [('OP_EXT_WRITEL', 'PMIC_ARB_OP_EXT_WRITEL'), ('OP_EXT_READL', 'PMIC_ARB_OP_EXT_READL'),
                    ('STATUS_DONE', 'PMIC_ARB_STATUS_DONE'), ('STATUS_FAILURE', 'PMIC_ARB_STATUS_FAILURE'),
                    ('STATUS_DENIED', 'PMIC_ARB_STATUS_DENIED'), ('STATUS_DROPPED', 'PMIC_ARB_STATUS_DROPPED')]:
        check(f'{tag} {rust}', rust_const(rust), c_enum(s, c))
    # Table offsets: channel map, ownership, observer and channel strides, irq-owner flag, PPID field, command word.
    n = norm(s)
    if tag == 'r11':
        map_off = int(re.search(r'channel_map_offset_v5\(u16 n\)\s*\{\s*return (0x[0-9a-fA-F]+) \+ 0x4 \* n;', s).group(1), 0)
        own_off = int(re.search(r'SPMI_OWNERSHIP_TABLE_REG\(N\)\s+\((0x[0-9a-fA-F]+) \+ \(4 \* \(N\)\)\)', s).group(1), 0)
        offset = norm(func_body(s, 'pmic_arb_offset_v5'))
        write_owner_rule = '!valid||pa->apid_data[apid].write_owner==pa->ee' in n
        ppid_of_address = 'ppid=(sid<<8)|(addr>>8);' in norm(func_body(s, 'pmic_arb_ppid_to_apid_v5'))
        ppid_field = 'ppid=(regval>>8)&PMIC_ARB_PPID_MASK;' in n
    else:
        map_off = int(re.search(r'pmic_arb_apid_map_offset_v5\(u16 n\)\s*\{\s*return (0x[0-9a-fA-F]+) \+ 0x4 \* n;', s).group(1), 0)
        own_off = int(re.search(r'pmic_arb_apid_owner_v2\([^)]*\)\s*\{\s*return bus->cnfg \+ (0x[0-9a-fA-F]+) \+ 0x4 \* n;', s).group(1), 0)
        offset = norm(func_body(s, 'pmic_arb_offset_v5'))
        write_owner_rule = '!valid||apidd->write_ee==pmic_arb->ee' in n
        ppid_of_address = 'u16ppid=(sid<<8)|(addr>>8);' in offset
        ppid_field = 'ppid=(regval>>8)&PMIC_ARB_PPID_MASK;' in n
    check(f'{tag} channel map offset v5', rust_const('CORE_CHANNEL_MAP'), map_off)
    check(f'{tag} ownership table', rust_const('CNFG_OWNERSHIP'), own_off)
    ee = 'pa->ee' if tag == 'r11' else 'pmic_arb->ee'
    check(f'{tag} observer offset', True, f'0x{rust_const("OBS_EE_STRIDE"):x}*{ee}+0x{rust_const("OBS_APID_STRIDE"):x}*apid' in offset)
    check(f'{tag} channel offset', True, f'0x{rust_const("CHNL_APID_STRIDE"):x}*apid;' in offset)
    check(f'{tag} command word', True, '(opc<<27)|((addr&0xff)<<4)|(bc&0x7)' in norm(func_body(s, 'pmic_arb_fmt_cmd_v2')))
    check(f'{tag} irq owner flag', True, 'PMIC_ARB_CHAN_IS_IRQ_OWNER(reg)((reg)&BIT(24))' in n)
    check(f'{tag} ppid field', True, ppid_field and c_define(s, 'PMIC_ARB_PPID_MASK') == 0xfff)
    check(f'{tag} write owner field', True, 'SPMI_OWNERSHIP_PERIPH2OWNER(X)((X)&0x7)' in n)
    check(f'{tag} ppid of address', True, ppid_of_address)
    check(f'{tag} duplicate channel rule', True, write_owner_rule)
# Interrupt registers: per-channel enable, status, clear in the channel block, accumulated status in `intr`, and the
# peripheral-side qpnp registers used by controls.rs.
controls = (pathlib.Path(__file__).resolve().parents[1] / 'src/controls.rs').read_text()
for tag in ['r11', 'ml']:
    n = norm(sources[tag])
    check(f'{tag} acc enable', True, f'0x{rust_const("CHNL_ACC_ENABLE"):x}+0x10000*n' in n)
    check(f'{tag} irq status', True, f'0x{rust_const("CHNL_IRQ_STATUS"):x}+0x10000*n' in n)
    check(f'{tag} irq clear', True, f'0x{rust_const("CHNL_IRQ_CLEAR"):x}+0x10000*n' in n)
    check(f'{tag} owner acc status', True, f'0x{rust_const("INTR_EE_STRIDE"):x}*m+0x4*n' in n)
    for name, want in [('SET_TYPE', 0x11), ('LATCHED_CLR', 0x14), ('EN_SET', 0x15), ('EN_CLR', 0x16)]:
        check(f'{tag} QPNPINT_REG_{name}', want, int(re.search(rf'QPNPINT_REG_{name}\s*=\s*(0x[0-9a-fA-F]+)', sources[tag]).group(1), 0))
check('intr base in layout', 0x0e700000, int(re.search(r'intr: (0x[0-9a-fA-F_]+) \}', rs).group(1).replace('_', ''), 0))
check('QPNP register constants in controls.rs', True,
      all(x in controls for x in ['QPNP_TYPE: u16 = 0x11', 'QPNP_LATCHED_CLR: u16 = 0x14', 'QPNP_EN_SET: u16 = 0x15', 'QPNP_EN_CLR: u16 = 0x16']))
# Timeouts: the engine keeps the larger one, each poll one microsecond.
check('r11 timeout polls', 100, c_define(sources['r11'], 'PMIC_ARB_TIMEOUT_US'))
check('ml timeout polls', 1000, c_define(sources['ml'], 'PMIC_ARB_TIMEOUT_US'))
check('crate timeout polls', 1000, rust_const('TIMEOUT_POLLS'))
check('crate unlock offset', 0xd0, rust_const('UNLOCK_OFFSET'))
# No non-data command (reset, sleep, shutdown, wakeup) exists in the engine.
check('no non-data opcodes in crate', True, not re.search(r'OP_(RESET|SLEEP|SHUTDOWN|WAKEUP)', rs))

bad = [r for r in rows if not r['ok']]
print(f'{len(rows) - len(bad)} of {len(rows)} comparisons match')
if a.record:
    if a.record.exists():
        sys.exit('record exists; choose a new name')
    a.record.write_text(json.dumps({'r11_sha256': R11_SHA256, 'ml_sha256': ML_SHA256, 'rows': rows, 'pass': not bad}, indent=1) + '\n')
sys.exit(1 if bad else 0)
