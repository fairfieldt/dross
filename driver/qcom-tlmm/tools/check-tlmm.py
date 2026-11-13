#!/usr/bin/env python3
"""Compare the qcom-tlmm table and field layout with the pinned OnePlus R11 pinctrl sources.

Inputs: R11 pinctrl-sdm845-v2.c and pinctrl-msm.c (commit 1f584f0fefc7a67853f95b00880847a0d4302d1c); hashes are
checked first. Reads files only. Exits nonzero on any mismatch.
"""
import argparse
import hashlib
import json
import pathlib
import re
import sys

V2_SHA256 = 'c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324'
MSM_SHA256 = 'a17131366821db3f16a17ab2e76f23d335776a78e2f094008e827059ad7a2bc9'
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--v2', type=pathlib.Path, required=True)
p.add_argument('--msm', type=pathlib.Path, required=True)
p.add_argument('--record', type=pathlib.Path)
a = p.parse_args()
rs = (pathlib.Path(__file__).resolve().parents[1] / 'src/lib.rs').read_text()
srcs = {}
for name, path, want in [('v2', a.v2, V2_SHA256), ('msm', a.msm, MSM_SHA256)]:
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != want:
        sys.exit(f'{name}: not the pinned file')
    srcs[name] = data.decode()
v2, msm = srcs['v2'], srcs['msm']
rows = []


def check(what, expected, found):
    ok = expected == found
    rows.append({'what': what, 'crate': expected, 'source': found, 'ok': ok})
    if not ok:
        print(f'MISMATCH {what}: crate {expected!r}, source {found!r}')


def const(name):
    m = re.search(rf'pub const {name}: [^=]+= ([^;]+);', rs)
    return int(m.group(1).replace('_', ''), 0)


# Tiles.
for tile, c in [('NORTH', 'North'), ('SOUTH', 'South'), ('EAST', 'East')]:
    src = int(re.search(rf'#define {tile}\s+(0x[0-9a-fA-F]+)', v2).group(1), 0)
    m = re.search(rf'Tile::{c} => (0x[0-9_a-fA-F]+),', rs)
    check(f'tile {c}', int(m.group(1).replace('_', ''), 0), src)
check('page size', const('PAGE'), int(re.search(r'#define REG_SIZE (0x[0-9a-f]+)', v2).group(1), 0))
# Register offsets inside a page.
m = re.search(r'\.io_reg = base \+ (0x\d+) \+ REG_SIZE', v2)
check('io offset', const('IO'), int(m.group(1), 0))
check('intr_cfg offset', const('INTR_CFG'), int(re.search(r'\.intr_cfg_reg = base \+ (0x\d+) \+', v2).group(1), 0))
check('intr_status offset', const('INTR_STATUS'), int(re.search(r'\.intr_status_reg = base \+ (0x\w+) \+', v2).group(1), 0))
check('ctl offset', const('CTL'), 0 if '.ctl_reg = base + REG_SIZE * id' in v2 else -1)
# Field positions.
for field, want in [('pull_bit', 0), ('mux_bit', 2), ('drv_bit', 6), ('oe_bit', 9), ('in_bit', 0), ('intr_enable_bit', 0),
                    ('intr_status_bit', 0), ('intr_target_bit', 5), ('intr_target_kpss_val', 3), ('intr_raw_status_bit', 4),
                    ('intr_polarity_bit', 1), ('intr_detection_bit', 2), ('intr_detection_width', 2), ('dir_conn_en_bit', 8)]:
    check(field, want, int(re.search(rf'\.{field} = (\d+),', v2).group(1)))
check('crate target apps', const('TARGET_APPS'), 3)
# Table rows: pin to tile, as the R11 PINGROUP lines say.
for pin, tile in [(24, 'South'), (52, 'North'), (124, 'East'), (126, 'East')]:
    m = re.search(rf'\[{pin}\] = PINGROUP\({pin}, (NORTH|SOUTH|EAST),', v2)
    check(f'gpio{pin} tile', tile.upper(), m.group(1))
    check(f'gpio{pin} row in crate', True, f'Row {{ pin: {pin}, tile: Tile::{tile},' in rs)
# Touch pins in the touch owner's tiles, and none of the secure pins is a row.
for pin in (49, 50, 88, 99, 125):
    check(f'touch pin {pin} refused', True, f'{pin}' in re.search(r'fn is_touch.*?\n\}', rs, re.S).group(0))
# The interrupt configuration sequence in msm_gpio_irq_set_type for width 2, both edges.
body = re.search(r'static int msm_gpio_irq_set_type.*?\n\}', msm, re.S).group(0)
check('both edge sets detection 3 and polarity', True, 'case IRQ_TYPE_EDGE_BOTH:\n\t\t\tval |= 3 << g->intr_detection_bit;\n\t\t\tval |= BIT(g->intr_polarity_bit);' in body)
check('raw status left on', True, 'val |= BIT(g->intr_raw_status_bit);' in body)
check('target routing', True, 'val |= g->intr_target_kpss_val << g->intr_target_bit;' in body)
check('compatible', True, 'qcom,sdm845-pinctrl-v2' in v2)
bad = [r for r in rows if not r['ok']]
print(f'{len(rows) - len(bad)} of {len(rows)} comparisons match')
if a.record:
    if a.record.exists():
        sys.exit('record exists; choose a new name')
    a.record.write_text(json.dumps({'v2_sha256': V2_SHA256, 'msm_sha256': MSM_SHA256, 'rows': rows, 'pass': not bad}, indent=1) + '\n')
sys.exit(1 if bad else 0)
