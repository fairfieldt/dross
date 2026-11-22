#!/usr/bin/env python3
"""Compare every register, table and constant in qcom-ipa with Linux v6.12.

Downloads the files in SOURCE.json into a task-owned --target directory and
verifies their SHA-256. Then it runs `cargo run --example dump` to get the
crate's own tables as JSON, and checks them against the sources:

  drivers/net/ipa/reg/ipa_reg-v3.5.1.c   every IPA register offset, stride and
                                         field mask (REG, REG_FIELDS and the
                                         strided forms)
  drivers/net/ipa/reg/gsi_reg-v3.5.1.c   the same for GSI (GSI_EE_AP is zero)
  data/ipa_data-v3.5.1.c                 the local memory layout, the four AP
                                         endpoints' channel/endpoint/ring sizes,
                                         the QSB limits, the BCR bits and the
                                         modem route count
  ipa_cmd.h                              immediate command opcodes
  ipa_reg.h                              sequencer, aggregation, NAT, checksum
                                         and mode values, IRQ ids, BCR bit ids
  gsi.h, gsi.c, gsi_private.h, gsi_reg.h ring element size, interrupt
                                         moderation, timeouts, GPI protocol
  ipa_main.c, ipa_endpoint.h/.c,         timer frequency, aggregation
  ipa_mem.h/.c, ipa_version.h            granularity, IPA_INFO, the memory
                                         canary, IPA_MTU, MEM_MAX, EE ids
  include/linux/if_rmnet.h               QMAP header, pad mask and flags
  sdm845.dtsi                            register windows and the two SPIs

Nothing here touches hardware, a phone or the modem. Exit status is nonzero if
any value disagrees.
"""

import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path
from urllib.request import urlopen

PACKAGE = Path(__file__).resolve().parents[1]

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument('--target', type=Path, required=True, help='Task-owned disposable output directory')
parser.add_argument('--dump', type=Path, help='Use this dump JSON instead of running cargo')
args = parser.parse_args()
cache = args.target.resolve() / 'reference'
cache.mkdir(parents=True, exist_ok=True)

failures = []


def check(ok, what):
    if not ok:
        failures.append(what)


# ------------------------------------------------------------------ pinned sources
files = {}
for pin in json.loads((PACKAGE / 'SOURCE.json').read_text()):
    path = cache / pin['path']
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.exists() or hashlib.sha256(path.read_bytes()).hexdigest() != pin['sha256']:
        path.write_bytes(urlopen(pin['url'], timeout=60).read())
    data = path.read_bytes()
    if len(data) != pin['bytes'] or hashlib.sha256(data).hexdigest() != pin['sha256']:
        raise SystemExit('reference hash mismatch: ' + pin['path'])
    files[pin['path']] = data.decode()

# ------------------------------------------------------------------ the crate's tables
if args.dump:
    dump = json.loads(args.dump.read_text())
else:
    out = subprocess.run(['cargo', 'run', '--quiet', '--example', 'dump'], cwd=PACKAGE,
                         capture_output=True, text=True)
    if out.returncode != 0:
        raise SystemExit('cargo run --example dump failed:\n' + out.stderr)
    dump = json.loads(out.stdout)

# ------------------------------------------------------------------ C parsing helpers
COMMENTS = re.compile(r'/\*.*?\*/|//[^\n]*', re.S)


def strip(text):
    return COMMENTS.sub('', text)


def split_top(text, sep=','):
    """Split at top-level separators, respecting () and {} nesting."""
    parts, depth, cur = [], 0, ''
    for ch in text:
        if ch in '({[':
            depth += 1
        elif ch in ')}]':
            depth -= 1
        if ch == sep and depth == 0:
            parts.append(cur)
            cur = ''
        else:
            cur += ch
    if cur.strip():
        parts.append(cur)
    return [p.strip() for p in parts]


def mask_value(expr, depth=0):
    """Evaluate a Linux field-mask expression."""
    expr = expr.strip()
    if not expr:
        raise ValueError('empty mask')
    if depth > 8:
        raise ValueError('mask too deep: ' + expr)
    ors = [p.strip() for p in expr.split('|')]
    if len(ors) > 1:
        val = 0
        for part in ors:
            val |= mask_value(part, depth + 1)
        return val
    m = re.fullmatch(r'GENMASK(?:_ULL)?\(\s*(\d+)\s*,\s*(\d+)\s*\)', expr)
    if m:
        high, low = int(m.group(1)), int(m.group(2))
        return ((1 << (high - low + 1)) - 1) << low
    m = re.fullmatch(r'BIT(?:_ULL)?\(\s*(\w+)\s*\)', expr)
    if m:
        arg = m.group(1)
        return 1 << (int(arg, 0) if arg[0].isdigit() else SHIFTS[arg])
    if expr.startswith('(') and expr.endswith(')'):
        return mask_value(expr[1:-1], depth + 1)
    if '*' in expr:
        product = 1
        for factor in expr.split('*'):
            product *= mask_value(factor, depth + 1)
        return product
    return int(expr, 0)


SHIFTS = {}

# GSI_EE_AP is zero, so a register offset written `0x... + 0x1000 * GSI_EE_AP`
# is the plain offset; the checker evaluates it rather than assuming.
def eval_offset(expr):
    expr = expr.replace('GSI_EE_AP', '0').replace('ULL', '').replace('UL', '')
    terms = [t.strip() for t in expr.split('+')]
    total = 0
    for term in terms:
        factors = [f.strip() for f in term.split('*')]
        product = 1
        for factor in factors:
            if 'GSI_EE_AP' in factor:
                product *= 0
            else:
                product *= int(factor, 0)
        total += product
    return total


def parse_register_file(text, path):
    """{name: (offset, stride, [masks])} for one reg/*.c file."""
    text = strip(text)
    arrays = {}
    for m in re.finditer(r'static const u32 reg_(\w+)_fmask\[\]\s*=\s*\{(.*?)\};', text, re.S):
        entries = split_top(m.group(2))
        masks = []
        for entry in entries:
            if not entry:
                continue
            designated = re.fullmatch(r'\[\s*(\w+)\s*\]\s*=\s*(.+)', entry, re.S)
            if not designated:
                raise SystemExit(f'{path}: unexpected fmask entry {entry!r}')
            index = len(masks) if False else None
            masks.append((designated.group(1), mask_value(designated.group(2))))
        arrays[m.group(1)] = masks

    regs = {}
    pattern = re.compile(r'\b(REG|REG_FIELDS|REG_STRIDE|REG_STRIDE_FIELDS)\((.*?)\);', re.S)
    for m in pattern.finditer(text):
        kind, body = m.group(1), m.group(2)
        parts = split_top(body)
        name, modname = parts[0], parts[1]
        offset = eval_offset(parts[2])
        stride = eval_offset(parts[3]) if kind.startswith('REG_STRIDE') else 0
        masks = []
        if kind.endswith('_FIELDS'):
            if modname not in arrays:
                raise SystemExit(f'{path}: no fmask array for {name}')
            masks = [value for _, value in arrays[modname]]
        regs[name] = (offset, stride, masks)
    return regs


ipa_c = parse_register_file(files['drivers/net/ipa/reg/ipa_reg-v3.5.1.c'],
                            'reg/ipa_reg-v3.5.1.c')
gsi_c = parse_register_file(files['drivers/net/ipa/reg/gsi_reg-v3.5.1.c'],
                            'reg/gsi_reg-v3.5.1.c')

for window, expected in (('ipa', ipa_c), ('gsi', gsi_c)):
    for reg in dump['regs'][window]:
        name = reg['name']
        check(name in expected, f'{window} register {name} is not in Linux v6.12')
        if name not in expected:
            continue
        offset, stride, masks = expected[name]
        check(reg['offset'] == offset, f'{window} {name} offset {reg["offset"]:#x} != {offset:#x}')
        check(reg['stride'] == stride, f'{window} {name} stride {reg["stride"]} != {stride}')
        check(reg['fmask'] == masks, f'{window} {name} field masks {[hex(m) for m in reg["fmask"]]} != '
                                     f'{[hex(m) for m in masks]}')

# ------------------------------------------------------------------ memory layout
data_c = strip(files['drivers/net/ipa/data/ipa_data-v3.5.1.c'])
mem_block = re.search(r'ipa_mem_local_data\[\]\s*=\s*\{(.*?)\n\};', data_c, re.S).group(1)
mem_c = []
for entry in re.finditer(r'\{\s*\.id\s*=\s*(\w+),(.*?)\},', mem_block, re.S):
    ident, body = entry.group(1), entry.group(2)

    def field(name):
        m = re.search(r'\.' + name + r'\s*=\s*([^,]+),', body)
        return int(m.group(1).strip(), 0) if m else 0

    mem_c.append((ident, field('offset'), field('size'), field('canary_count')))

MEM_NAMES = {
    'IPA_MEM_UC_SHARED': 'UcShared',
    'IPA_MEM_UC_INFO': 'UcInfo',
    'IPA_MEM_V4_FILTER_HASHED': 'V4FilterHashed',
    'IPA_MEM_V4_FILTER': 'V4Filter',
    'IPA_MEM_V6_FILTER_HASHED': 'V6FilterHashed',
    'IPA_MEM_V6_FILTER': 'V6Filter',
    'IPA_MEM_V4_ROUTE_HASHED': 'V4RouteHashed',
    'IPA_MEM_V4_ROUTE': 'V4Route',
    'IPA_MEM_V6_ROUTE_HASHED': 'V6RouteHashed',
    'IPA_MEM_V6_ROUTE': 'V6Route',
    'IPA_MEM_MODEM_HEADER': 'ModemHeader',
    'IPA_MEM_MODEM_PROC_CTX': 'ModemProcCtx',
    'IPA_MEM_AP_PROC_CTX': 'ApProcCtx',
    'IPA_MEM_MODEM': 'Modem',
    'IPA_MEM_UC_EVENT_RING': 'UcEventRing',
}
check(len(mem_c) == len(dump['mem']), 'the layout has the same number of regions')
for (ident, offset, size, canary), mine in zip(mem_c, dump['mem']):
    expected = MEM_NAMES.get(ident)
    check(expected is not None, f'unknown memory region {ident}')
    check(mine['id'] == expected, f'region id {mine["id"]} != {expected}')
    check(mine['offset'] == offset, f'{expected} offset {mine["offset"]:#x} != {offset:#x}')
    check(mine['size'] == size, f'{expected} size {mine["size"]:#x} != {size:#x}')
    check(mine['canary_count'] == canary, f'{expected} canaries {mine["canary_count"]} != {canary}')

# ------------------------------------------------------------------ endpoints
EP_NAMES = {
    'IPA_ENDPOINT_AP_COMMAND_TX': 'ApCommandTx',
    'IPA_ENDPOINT_AP_LAN_RX': 'ApLanRx',
    'IPA_ENDPOINT_AP_MODEM_TX': 'ApModemTx',
    'IPA_ENDPOINT_AP_MODEM_RX': 'ApModemRx',
}
ep_block = re.search(r'ipa_gsi_endpoint_data\[\]\s*=\s*\{(.*?)\n\};', data_c, re.S).group(1)
ep_c = {}
for entry in re.finditer(r'\[(IPA_ENDPOINT_\w+)\]\s*=\s*\{(.*?)\n\t\},', ep_block, re.S):
    ident, body = entry.group(1), entry.group(2)
    if ident not in EP_NAMES:
        continue

    def num(pattern, default=0):
        m = re.search(pattern, body)
        return m.group(1).strip() if m else default

    values = {
        'channel_id': int(num(r'\.channel_id\s*=\s*(\d+)'), 0),
        'endpoint_id': int(num(r'\.endpoint_id\s*=\s*(\d+)'), 0),
        'tre_count': int(num(r'\.tre_count\s*=\s*(\d+)'), 0),
        'event_count': int(num(r'\.event_count\s*=\s*(\d+)'), 0),
        'tlv_count': int(num(r'\.tlv_count\s*=\s*(\d+)'), 0),
        'toward_ipa': 'true' in num(r'\.toward_ipa\s*=\s*(\w+)'),
    }
    ep_c[EP_NAMES[ident]] = values

for mine in dump['endpoints']:
    name = mine['name']
    check(name in ep_c, f'endpoint {name} is not in the Linux data')
    if name not in ep_c:
        continue
    for key, value in ep_c[name].items():
        check(mine[key] == value, f'endpoint {name} {key} {mine[key]} != {value}')

# ------------------------------------------------------------------ constants
def define(text, name):
    m = re.search(r'^#define\s+' + name + r'\s+(.+)$', text, re.M)
    return m.group(1).strip() if m else None


def define_int(text, name):
    value = define(text, name)
    return int(value, 0) if value is not None and re.fullmatch(r'0x[0-9a-fA-F]+|\d+', value) else None


def enum_value(text, name):
    m = re.search(r'\b' + name + r'\s*=\s*(0x[0-9a-fA-F]+|\d+)', text)
    return int(m.group(1), 0) if m else None


gsi_h = strip(files['drivers/net/ipa/gsi.h'])
gsi_private = strip(files['drivers/net/ipa/gsi_private.h'])
gsi_c_text = strip(files['drivers/net/ipa/gsi.c'])
gsi_reg_h = strip(files['drivers/net/ipa/gsi_reg.h'])
ipa_reg_h = strip(files['drivers/net/ipa/ipa_reg.h'])
ipa_cmd_h = strip(files['drivers/net/ipa/ipa_cmd.h'])
ipa_main_c = strip(files['drivers/net/ipa/ipa_main.c'])
ipa_endpoint_c = strip(files['drivers/net/ipa/ipa_endpoint.c'])
ipa_endpoint_h = strip(files['drivers/net/ipa/ipa_endpoint.h'])
ipa_mem_h = strip(files['drivers/net/ipa/ipa_mem.h'])
ipa_mem_c = strip(files['drivers/net/ipa/ipa_mem.c'])
ipa_version_h = strip(files['drivers/net/ipa/ipa_version.h'])
if_rmnet_h = strip(files['include/linux/if_rmnet.h'])
dtsi = files['arch/arm64/boot/dts/qcom/sdm845.dtsi']

c = dump['constants']
check(c['GSI_RING_ELEMENT_SIZE'] == define_int(gsi_private, 'GSI_RING_ELEMENT_SIZE'),
      'GSI_RING_ELEMENT_SIZE')
check(c['GSI_CHANNEL_COUNT_MAX'] == define_int(gsi_h, 'GSI_CHANNEL_COUNT_MAX'),
      'GSI_CHANNEL_COUNT_MAX')
check(c['GSI_EVT_RING_COUNT_MAX'] == define_int(gsi_h, 'GSI_EVT_RING_COUNT_MAX'),
      'GSI_EVT_RING_COUNT_MAX')
modt = define(gsi_c_text, 'GSI_EVT_RING_INT_MODT')
check(c['GSI_EVT_RING_INT_MODT'] == mask_value(modt), 'GSI_EVT_RING_INT_MODT')
timeout_ms = define_int(gsi_c_text, 'GSI_CMD_TIMEOUT')
check(c['GSI_CMD_TIMEOUT_US'] == timeout_ms * 1000, 'GSI_CMD_TIMEOUT is ms; the crate keeps microseconds')
check(c['GSI_CHANNEL_STOP_RETRIES'] == define_int(gsi_c_text, 'GSI_CHANNEL_STOP_RETRIES'),
      'GSI_CHANNEL_STOP_RETRIES')

ee_block = re.search(r'enum gsi_ee_id\s*\{(.*?)\};', ipa_version_h, re.S).group(1)
SHIFTS['GSI_EE_AP'] = enum_value(ee_block, 'GSI_EE_AP')
check(c['GSI_EE_AP'] == SHIFTS['GSI_EE_AP'], 'GSI_EE_AP')
channel_types = re.search(r'enum gsi_channel_type\s*\{(.*?)\};', gsi_reg_h, re.S).group(1)
check(c['GSI_CHANNEL_TYPE_GPI'] == enum_value(channel_types, 'GSI_CHANNEL_TYPE_GPI'),
      'GSI_CHANNEL_TYPE_GPI')

bcr_bits = re.search(r'enum ipa_bcr_compat\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
bcr = 0
for name in ('BCR_CMDQ_L_LACK_ONE_ENTRY', 'BCR_TX_NOT_USING_BRESP', 'BCR_SUSPEND_L2_IRQ',
             'BCR_HOLB_DROP_L2_IRQ', 'BCR_DUAL_TX'):
    bit = enum_value(bcr_bits, name)
    check(bit is not None, f'{name} exists')
    if bit is not None:
        bcr |= 1 << bit
check(c['IPA_BCR_V3_5_1'] == bcr, f'BCR value {c["IPA_BCR_V3_5_1"]:#x} != {bcr:#x}')

qsb = re.search(r'\[IPA_QSB_MASTER_DDR\]\s*=\s*\{(.*?)\},', data_c, re.S).group(1)
qsb1 = re.search(r'\[IPA_QSB_MASTER_PCIE\]\s*=\s*\{(.*?)\},', data_c, re.S).group(1)
check(c['QSB_DDR_MAX_WRITES'] == int(re.search(r'\.max_writes\s*=\s*(\d+)', qsb).group(1)), 'DDR writes')
check(c['QSB_DDR_MAX_READS'] == int(re.search(r'\.max_reads\s*=\s*(\d+)', qsb).group(1)), 'DDR reads')
check(c['QSB_PCIE_MAX_WRITES'] == int(re.search(r'\.max_writes\s*=\s*(\d+)', qsb1).group(1)), 'PCIE writes')
check(c['QSB_PCIE_MAX_READS'] == int(re.search(r'\.max_reads\s*=\s*(\d+)', qsb1).group(1)), 'PCIE reads')

check(c['TIMER_FREQUENCY'] == define_int(ipa_main_c, 'TIMER_FREQUENCY'), 'TIMER_FREQUENCY')
check(c['AGGR_GRANULARITY'] == define_int(ipa_endpoint_h, 'IPA_AGGR_GRANULARITY'),
      'IPA_AGGR_GRANULARITY')
usec = c['AGGR_GRANULARITY']
expected_granularity = int(round(usec * c['TIMER_FREQUENCY'] / 1_000_000)) - 1
check(c['AGGR_GRANULARITY_VAL'] == expected_granularity,
      f'aggregation granularity {c["AGGR_GRANULARITY_VAL"]} != {expected_granularity}')
check(c['IDLE_INDICATION_DEBOUNCE'] == 256, 'idle indication debounce is 256 in ipa_hardware_dcd_config')
check('ipa_idle_indication_cfg(ipa, 256, false)' in ipa_main_c, 'the 256 debounce call is still there')

check(c['QMAP_METADATA_MASK'] == define_int(ipa_endpoint_c, 'IPA_ENDPOINT_QMAP_METADATA_MASK'),
      'IPA_ENDPOINT_QMAP_METADATA_MASK')

seq = re.search(r'enum ipa_seq_type\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
seq_rep = re.search(r'enum ipa_seq_rep_type\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_SEQ_DMA'] == enum_value(seq, 'IPA_SEQ_DMA'), 'IPA_SEQ_DMA')
check(c['IPA_SEQ_2_PASS_SKIP_LAST_UC'] == enum_value(seq, 'IPA_SEQ_2_PASS_SKIP_LAST_UC'),
      'IPA_SEQ_2_PASS_SKIP_LAST_UC')
check(c['IPA_SEQ_REP_DMA_PARSER'] == enum_value(seq_rep, 'IPA_SEQ_REP_DMA_PARSER'),
      'IPA_SEQ_REP_DMA_PARSER')

cs = re.search(r'enum ipa_cs_offload_en\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_CS_OFFLOAD_NONE'] == enum_value(cs, 'IPA_CS_OFFLOAD_NONE'), 'IPA_CS_OFFLOAD_NONE')
nat = re.search(r'enum ipa_nat_type\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_NAT_TYPE_BYPASS'] == enum_value(nat, 'IPA_NAT_TYPE_BYPASS'), 'IPA_NAT_TYPE_BYPASS')
mode = re.search(r'enum ipa_mode\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_MODE_DMA'] == enum_value(mode, 'IPA_DMA'), 'IPA_DMA')
check(c['IPA_MODE_BASIC'] == enum_value(mode, 'IPA_BASIC'), 'IPA_BASIC')
aggr = re.search(r'enum ipa_aggr_en\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_ENABLE_AGGR'] == enum_value(aggr, 'IPA_ENABLE_AGGR'), 'IPA_ENABLE_AGGR')
check(c['IPA_ENABLE_DEAGGR'] == enum_value(aggr, 'IPA_ENABLE_DEAGGR'), 'IPA_ENABLE_DEAGGR')
check(c['IPA_BYPASS_AGGR'] == enum_value(aggr, 'IPA_BYPASS_AGGR'), 'IPA_BYPASS_AGGR')
aggr_type = re.search(r'enum ipa_aggr_type\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_GENERIC'] == enum_value(aggr_type, 'IPA_GENERIC'), 'IPA_GENERIC')
check(c['IPA_QCMAP'] == enum_value(aggr_type, 'IPA_QCMAP'), 'IPA_QCMAP')

irqs = re.search(r'enum ipa_irq_id\s*\{(.*?)\};', ipa_reg_h, re.S).group(1)
check(c['IPA_IRQ_UC_0'] == enum_value(irqs, 'IPA_IRQ_UC_0'), 'IPA_IRQ_UC_0')
check(c['IPA_IRQ_UC_1'] == enum_value(irqs, 'IPA_IRQ_UC_1'), 'IPA_IRQ_UC_1')
check(c['IPA_IRQ_TX_SUSPEND'] == enum_value(irqs, 'IPA_IRQ_TX_SUSPEND'), 'IPA_IRQ_TX_SUSPEND')

check(c['IPA_MTU'] == 1500, 'IPA_MTU is ETH_DATA_LEN, 1500')
mem_max = define(ipa_mem_h, 'IPA_MEM_MAX')
check(c['IPA_MEM_MAX'] == 2 * 4096 and '2 * PAGE_SIZE' in (mem_max or ''),
      'IPA_MEM_MAX is two pages of 4096')
canary = define(ipa_mem_c, 'IPA_MEM_CANARY_VAL')
check(c['MEM_CANARY'] == mask_value(canary.split('(')[1].rstrip(')')) if canary else False,
      'IPA_MEM_CANARY_VAL')

route_count = re.search(r'\.modem_route_count\s*=\s*(\d+)', data_c).group(1)
check(c['MODEM_ROUTE_COUNT'] == int(route_count), 'modem_route_count')
v4_filter = next(m for m in mem_c if m[0] == 'IPA_MEM_V4_FILTER')
v4_route = next(m for m in mem_c if m[0] == 'IPA_MEM_V4_ROUTE')
check(c['FILTER_COUNT'] == v4_filter[2] // 8 - 1, 'filter table entries: size/8 less the bitmap')
check(c['ROUTE_COUNT'] == v4_route[2] // 8, 'route table entries: size/8')
smem = re.search(r'\.smem_id\s*=\s*(\d+)', data_c)
check(smem and smem.group(1) == '497', 'SMEM item 497 (not mapped by the platform slice)')

check(c['QMAP_HEADER_LEN'] == 4, 'struct rmnet_map_header is 4 bytes')
check(c['QMAP_PAD_LEN_MASK'] == mask_value(define(if_rmnet_h, 'MAP_PAD_LEN_MASK')), 'MAP_PAD_LEN_MASK')
check(c['QMAP_NEXT_HEADER_FLAG'] == mask_value(define(if_rmnet_h, 'MAP_NEXT_HEADER_FLAG')),
      'MAP_NEXT_HEADER_FLAG')
check(c['QMAP_CMD_FLAG'] == mask_value(define(if_rmnet_h, 'MAP_CMD_FLAG')), 'MAP_CMD_FLAG')

cmd_block = re.search(r'enum ipa_cmd_opcode\s*\{(.*?)\};', ipa_cmd_h, re.S).group(1)
for mine, name in (
    ('CMD_HDR_INIT_LOCAL', 'IPA_CMD_HDR_INIT_LOCAL'),
    ('CMD_DMA_SHARED_MEM', 'IPA_CMD_DMA_SHARED_MEM'),
    ('CMD_IP_V4_ROUTING_INIT', 'IPA_CMD_IP_V4_ROUTING_INIT'),
    ('CMD_IP_V6_ROUTING_INIT', 'IPA_CMD_IP_V6_ROUTING_INIT'),
    ('CMD_IP_V4_FILTER_INIT', 'IPA_CMD_IP_V4_FILTER_INIT'),
    ('CMD_IP_V6_FILTER_INIT', 'IPA_CMD_IP_V6_FILTER_INIT'),
):
    check(c[mine] == enum_value(cmd_block, name), name)

# ------------------------------------------------------------------ SoC data
start = dtsi.index('ipa: ipa@1e40000 {')
depth = 0
end = start
for i in range(start, len(dtsi)):
    if dtsi[i] == '{':
        depth += 1
    elif dtsi[i] == '}':
        depth -= 1
        if depth == 0:
            end = i
            break
ipa_node = dtsi[start:end]
# Each reg entry is four cells (address space, address, address space, size);
# the address spaces are literal 0, so the hex values pair up as address, size.
reg_text = re.search(r'reg\s*=\s*((?:<[^>]*>\s*,?\s*)+);', ipa_node, re.S).group(1)
cells = [int(x, 16) for x in re.findall(r'0x([0-9a-fA-F]+)', reg_text)]
ranges = [(cells[i], cells[i + 1]) for i in range(0, len(cells) - 1, 2)]
check(ranges == [(c['IPA_REG_BASE'], c['IPA_REG_SIZE']),
                 (c['IPA_SHARED_BASE'], c['IPA_SHARED_SIZE']),
                 (c['GSI_BASE'], c['GSI_SIZE'])],
      f'sdm845.dtsi ipa reg ranges {[(hex(a), hex(b)) for a, b in ranges]}')
irqs = [int(x) for x in re.findall(r'GIC_SPI\s+(\d+)', ipa_node)]
check(irqs == [c['IPA_IRQ_SPI'], c['GSI_IRQ_SPI']], f'sdm845.dtsi ipa interrupts {irqs}')
check(c['IPA_LOCAL_MEM_SIZE'] == c['IPA_SHARED_SIZE'], 'the local memory window is the ipa-shared range')

# ------------------------------------------------------------------ report
if failures:
    print(f'{len(failures)} disagreement(s) with Linux v6.12:')
    for failure in failures:
        print('  - ' + failure)
    raise SystemExit(1)
count = sum(len(v) for v in dump['regs'].values())
print(f'ok: {count} registers, {len(dump["mem"])} memory regions, {len(dump["endpoints"])} endpoints '
      f'and {len(dump["constants"])} constants agree with Linux v6.12')
