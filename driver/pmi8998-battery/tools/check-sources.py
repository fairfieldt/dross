#!/usr/bin/env python3
"""Compare every register, bit and scale of pmi8998-battery with the pinned OnePlus R11 and Linux v6.12 sources.

Give it a directory holding the files listed in PINNED (fetch them from the commits in PROVENANCE.md); each SHA256 is
checked first. It evaluates the C #defines (BIT, GENMASK, base + offset, the stock device-tree bases), compares
them with src/regs.rs, and checks each row of READ_NAMES, so every register the crate reads is defined in a source at
the address the crate uses. It reads files only: no network, no phone. Exit status 1 on any mismatch.
"""
import argparse
import hashlib
import json
import pathlib
import re
import sys

PINNED = {
    'r11/smb-reg.h': '796a73597cfd29a5bf804668203f16b698f028606d2554c300c2176b696e5d77',
    'r11/qpnp-smb2.c': '9ba72017f2081a3e1a6122bf896c10336f68dc430f81a182863b5d4060b651d6',
    'r11/smb-lib.c': '1e3b6ca88aaeab4a82c3da223b60dc30896d969758bc9512770f80af0cee26a7',
    'r11/fg-reg.h': 'e1393142a7262d5403ec38cb085d6505cae29abbee19e1362d665edfd413da86',
    'r11/qpnp-fg-gen3.c': 'a3b53e4ba48636bf60fae5994431305d7f3947480e7182fd9d30e9ca92046589',
    'r11/qpnp-revid.c': '28402dbf8463dc247ed57edc8cb6ebe17d7db4aeb51c88bf0a7d4eedb9a5f015',
    'r11/qpnp-revid.h': 'b2234cb1a04912e3e795edf42a68feb680f5959b2b3ade5974e89a4ec5ca9a34',
    'r11/pmi8998.dtsi': 'c42a5fff1bbdb49bf8ac43f38173b947c9268176cd3d87775f4596a06a0e3ff8',
    'l612/qcom_pmi8998_charger.c': '292362c7409095078bd6d9701a552f78f982ac33a5fcb41260eecd5406273d55',
    'l612/qcom-spmi-pmic.c': 'cba250364921bfff3e8cfe10372906631cf2cba70365b2d75eabb8822084b9bd',
    'l612/qcom-spmi-pmic.h': '8a40cce8a28b78d4541253b99979243eef7f60d13245ae42832af1902f46a91d',
}

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('sources', type=pathlib.Path, help='directory with r11/ and l612/ as listed in PINNED')
p.add_argument('--record', type=pathlib.Path, help='write the comparisons here as JSON (must not exist)')
a = p.parse_args()
text = {}
for name, want in PINNED.items():
    data = (a.sources / name).read_bytes()
    got = hashlib.sha256(data).hexdigest()
    if got != want:
        sys.exit(f'{name}: SHA256 {got} is not the pinned {want}')
    text[name] = data.decode()

# Stock bases from R11 pmi8998.dtsi (the stock overlay uses the same nodes).
dtsi = text['r11/pmi8998.dtsi']
def node_base(node):
    m = re.search(rf'{re.escape(node)}@([0-9a-fA-F]+)\s*\{{[^}}]*?reg = <0x([0-9a-fA-F]+)', dtsi, re.S)
    if not m or int(m.group(1), 16) != int(m.group(2), 16):
        sys.exit(f'{node} not found in pmi8998.dtsi')
    return int(m.group(2), 16)
BASES = {'batt_soc_base': node_base('qcom,fg-batt-soc'), 'batt_info_base': node_base('qcom,fg-batt-info'),
         'revid_base': node_base('qcom,revid')}


def defines(src):
    out = {}
    for m in re.finditer(r'^#define\s+(\w+)(\(chip\))?\s+(.+?)\s*(?:/\*.*)?$', src, re.M):
        out[m.group(1)] = m.group(3)
    return out


DEFS = {
    'smb': defines(text['r11/smb-reg.h']),
    'fg': defines(text['r11/fg-reg.h']),
    'fg-gen3': {**defines(text['r11/fg-reg.h']), **defines(text['r11/qpnp-fg-gen3.c'])},
    'revid': {**defines(text['r11/qpnp-revid.c']), **defines(text['r11/qpnp-revid.h'])},
    'smb2': defines(text['r11/qpnp-smb2.c']),
    'ml': defines(text['l612/qcom_pmi8998_charger.c']),
    'ml-pmic': {**defines(text['l612/qcom-spmi-pmic.c']), **defines(text['l612/qcom-spmi-pmic.h'])},
}


def c_eval(expr, table, depth=0):
    if depth > 10:
        raise ValueError(expr)
    e = expr.replace('chip->', '')
    e = re.sub(r'BIT\((\d+)\)', lambda m: str(1 << int(m.group(1))), e)
    e = re.sub(r'GENMASK\((\d+),\s*(\d+)\)', lambda m: str(((1 << (int(m.group(1)) + 1)) - 1) & ~((1 << int(m.group(2))) - 1)), e)
    def name(m):
        n = m.group(0)
        if n in BASES:
            return str(BASES[n])
        if n in table:
            return f'({c_eval(table[n], table, depth + 1)})'
        raise KeyError(n)
    e = re.sub(r'\b[A-Za-z_]\w*\b', name, e)
    if not re.fullmatch(r'[0-9xXa-fA-F\s()+|<>~&-]*', e):
        raise ValueError(expr)
    return eval(e, {'__builtins__': {}})


def param(field, key):
    """A value from R11 qpnp-smb2.c's v1_params, e.g. ('fv', 'step_u')."""
    m = re.search(rf'static struct smb_params v1_params = \{{.*?\.{field}\s*=\s*\{{(.*?)\}}', text['r11/qpnp-smb2.c'], re.S)
    v = re.search(rf'\.{key}\s*=\s*(\d+)', m.group(1)) if m else None
    if not v:
        sys.exit(f'v1_params .{field}.{key} not found')
    return int(v.group(1))


crate = pathlib.Path(__file__).resolve().parents[1]
rs = (crate / 'src/regs.rs').read_text()
consts = {}
for m in re.finditer(r'^pub const (\w+): (u8|u16|u32|i64) = ([^;]+);', rs, re.M):
    # Earlier constants by value; Rust and Python share these literal and operator forms.
    expr = re.sub(r'\b([A-Z_][A-Z0-9_]+)\b', lambda x: f'({consts[x.group(1)][1]})', m.group(3))
    if not re.fullmatch(r'[0-9xXa-fA-F_\s()+|<>-]*', expr):
        sys.exit(f'{m.group(1)}: cannot evaluate {m.group(3)}')
    consts[m.group(1)] = (m.group(2), eval(expr, {'__builtins__': {}}))

rows = []
def check(what, crate_value, source, source_value):
    ok = crate_value == source_value
    rows.append({'what': what, 'crate': crate_value, 'source': source, 'value': source_value, 'ok': ok})
    if not ok:
        print(f'MISMATCH {what}: crate {crate_value:#x}, {source} {source_value:#x}')

# Constants whose C counterpart is not simply NAME or NAME_REG.
OVERRIDES = {
    'REVID_BASE': [('dtsi', 'revid_base')],
    'BATT_SOC_BASE': [('dtsi', 'batt_soc_base')],
    'BATT_INFO_BASE': [('dtsi', 'batt_info_base')],
    'REVID_REVISION3': [('revid', 'revid_base + REVID_REVISION3'), ('ml-pmic', 'PMIC_REV3')],
    'REVID_REVISION4': [('revid', 'revid_base + REVID_REVISION4'), ('ml-pmic', 'PMIC_REV4')],
    'REVID_TYPE': [('revid', 'revid_base + REVID_TYPE'), ('ml-pmic', 'PMIC_TYPE')],
    'REVID_SUBTYPE': [('revid', 'revid_base + REVID_SUBTYPE'), ('ml-pmic', 'PMIC_SUBTYPE')],
    'PMIC_TYPE_VALUE': [('ml-pmic', 'PMIC_TYPE_VALUE')],
    'PMI8998_SUBTYPE': [('revid', 'PMI8998_SUBTYPE'), ('ml-pmic', 'PMI8998_SUBTYPE')],
    'PMI8998_V2P0_REV4': [('revid', 'PMI8998_V2P0_REV4'), ('ml-pmic', 'PMIC_REV4_V2')],
    'BATT_MISSING_MASK': [('fg', 'BATT_MISSING_HW_BIT | BATT_MISSING_ALG_BIT | BATT_MISSING_CMP_BIT')],
    'JEITA_STS_MASK': [('fg', 'JEITA_TOO_HOT_STS_BIT | JEITA_HOT_STS_BIT | JEITA_COLD_STS_BIT | JEITA_TOO_COLD_STS_BIT')],
    'ENABLE_CHARGING_STAGES_MASK': [('smb', 'ENABLE_TRICKLE_BIT | ENABLE_PRE_CHARGING_BIT | ENABLE_FAST_CHARGING_BIT | '
                                            'ENABLE_FULLON_MODE_BIT')],
    'JEITA_EN_SOFT_MASK': [('smb', 'JEITA_EN_HOT_SL_FCV_BIT | JEITA_EN_COLD_SL_FCV_BIT | JEITA_EN_HOT_SL_CCC_BIT | '
                                   'JEITA_EN_COLD_SL_CCC_BIT')],
    'CURRENT_STEP_UA': [('ml', 'CURRENT_SCALE_FACTOR')] + [('param', f) for f in ['fcc', 'usb_icl', 'icl_stat', 'jeita_cc_comp']],
    'FV_MIN_UV': [('param', 'fv.min_u')],
    'FV_STEP_UV': [('param', 'fv.step_u')],
}
for name, (kind, value) in consts.items():
    sources = OVERRIDES.get(name)
    if sources is None:
        sources = []
        for table in ['smb', 'fg', 'fg-gen3', 'smb2', 'revid']:
            for c in [name + '_REG', name]:
                if c in DEFS[table]:
                    sources.append((table, c))
                    break
            if sources:
                break
        # Linux v6.12 names the same charger registers relative to 0x1000.
        if sources and sources[0][0] == 'smb':
            ml = DEFS['ml'].get(name)
            if ml is not None:
                sources.append(('ml+0x1000' if kind == 'u16' else 'ml', name))
    if not sources:
        sys.exit(f'{name}: no source names it')
    for table, expr in sources:
        if table == 'dtsi':
            got = BASES[expr]
        elif table == 'param':
            field, _, key = expr.partition('.')
            got = param(field, key or 'step_u')
        elif table == 'ml+0x1000':
            got = 0x1000 + c_eval(expr, DEFS['ml'])
        else:
            got = c_eval(expr, DEFS[table])
        check(name, value, f'{table}:{expr}', got)

# Every register read, by its C expression.
names = re.search(r'pub const READ_NAMES: \[\(u16, &str, &str\); (\d+)\] = \[(.*?)\n\];', rs, re.S)
read_rows = re.findall(r'\((0x[0-9a-f]+), "([\w-]+)", "([^"]+)"\)', names.group(2))
if len(read_rows) != int(names.group(1)):
    sys.exit('READ_NAMES did not parse')
for address, table, expr in read_rows:
    check(f'read {address}', int(address, 16), f'{table}:{expr}', c_eval(expr, DEFS[table]))

bad = [r for r in rows if not r['ok']]
print(f'{len(rows)} comparisons ({len(read_rows)} read registers, {len(rows) - len(read_rows)} constants), {len(bad)} mismatches')
if a.record:
    if a.record.exists():
        sys.exit(f'{a.record} exists')
    a.record.write_text(json.dumps({'pinned': PINNED, 'bases': BASES, 'rows': rows}, indent=1) + '\n')
sys.exit(1 if bad else 0)
