#!/usr/bin/env python3
"""Select the unchanged RTL8822C RF calibration graph from vendored rtw88."""
from pathlib import Path
import re
import sys

root = Path(__file__).resolve().parents[2]
linux = root / 'linux'


def block_end(text, start):
    tokens = re.compile(r'/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|[{}]', re.S)
    depth = 0
    for token in tokens.finditer(text, start):
        if token.group() == '{':
            depth += 1
        elif token.group() == '}':
            depth -= 1
            if depth == 0:
                return token.end()
    raise ValueError('unterminated C source block')


def declaration(source, pattern):
    match = re.search(pattern, source, re.M)
    assert match, pattern
    end = source.index(';', block_end(source, match.end() - 1)) + 1
    return source[match.start():end]


def functions(source):
    pattern = re.compile(r'^(?:static\s+)?(?:inline\s+)?(?:void|bool|u8|s8|u16|u32|s32|int)\s+([a-zA-Z_][a-zA-Z_0-9]*)\([^;{]*\)\s*\{', re.M)
    for match in pattern.finditer(source):
        yield match.group(1), match.start(), source[match.start():block_end(source, match.end() - 1)]


def selected(filename, names):
    source = (linux / filename).read_text()
    out = []
    found = set()
    for name, offset, body in functions(source):
        if name in names:
            out += [f'#line {source.count(chr(10), 0, offset)+1} "linux/{filename}"', body]
            found.add(name)
    assert found == names, (filename, names-found)
    return out


def macros(source):
    result = []
    lines = iter(source.splitlines())
    for line in lines:
        if line.startswith('#define'):
            value = [line]
            while value[-1].endswith('\\'):
                value.append(next(lines))
            result.append('\n'.join(value))
    return result


chip = (linux / 'rtw8822c.c').read_text()
main = (linux / 'main.h').read_text()
tables = (linux / 'rtw8822c_table.c').read_text()
fw = (linux / 'fw.h').read_text()
names = set()
for name, offset, body in functions(chip):
    if (chip.index('static void rtw8822c_rfk_handshake') <= offset < chip.index('static void rtw8822c_rf_init')
        or name == 'rtw8822c_do_iqk'
        or chip.index('void rtw8822c_parse_tbl_dpk') <= offset < chip.index('static void rtw8822c_dpk_track')):
        names.add(name)

result = ['/* Generated from unchanged Linux rtw88 sources; see PROVENANCE.md. */', '#include "types.h"']
result.append(next(line for line in chip.splitlines() if line.startswith('#define IQK_DONE_8822C')))
for filename in ['reg.h', 'rtw8822c.h', 'mac.h', 'fw.h']:
    result += macros((linux / filename).read_text())
for name in ['rtw_supported_band', 'rtw_rf_band', 'rtw_dm_cap']:
    result.append(declaration(main, rf'^enum {name}\s*\{{'))
for name in ['rtw_gapk_info', 'rtw_dpk_info']:
    result.append(declaration(main, rf'^struct {name}\s*\{{'))
result.append(declaration(fw, r'^struct rtw_iqk_para\s*\{'))
for name in ['rtw8822c_dpk_agc_phase', 'rtw8822c_dpk_one_shot_action']:
    result.append(declaration((linux / 'rtw8822c.h').read_text(), rf'^enum {name}\s*\{{'))
result.append('#include "bridge.h"')
result.append(declaration(chip, r'^static const struct rtw_ltecoex_addr rtw8822c_ltecoex_addr\s*=\s*\{'))
for match in re.finditer(r'^static const u32 (rtw8822c_dpk\w*)\[\]\s*=\s*\{', tables, re.M):
    name = match.group(1)
    result.append(tables[match.start():block_end(tables, match.end()-1)]+';')
    result.append(f'static const struct rtw_table {name}_tbl = {{.data={name}, .size=ARRAY_SIZE({name}), .parse=rtw8822c_parse_tbl_dpk}};')
result += ['#include "helpers.h"']
result += selected('util.c', {'ltecoex_read_reg', 'ltecoex_reg_write'})
result += selected('coex.c', {'rtw_coex_read_indirect_reg', 'rtw_coex_write_indirect_reg'})
result += selected('fw.h', {'rtw_h2c_pkt_set_header'})
result += selected('fw.c', {'rtw_fw_do_iqk', 'rtw_fw_inform_rfk_status'})
gapk_start = chip.index('static void rtw8822c_rfk_handshake')
dpk_start = chip.index('struct dpk_cfg_pair')
result += [f'#line {chip.count(chr(10),0,gapk_start)+1} "linux/rtw8822c.c"',
           chip[gapk_start:chip.index('static void rtw8822c_rf_init')]]
result += selected('rtw8822c.c', {'rtw8822c_do_iqk'})
result += [f'#line {chip.count(chr(10),0,dpk_start)+1} "linux/rtw8822c.c"',
           chip[dpk_start:chip.index('static void rtw8822c_dpk_track')]]
result += ['#line 1 "shim/rfk/entry.c"', (root / 'shim/rfk/entry.c').read_text()]
Path(sys.argv[1]).write_text('\n\n'.join(result)+'\n')
if '--inventory' in sys.argv:
    text = '\n'.join(body for name, _, body in functions(chip) if name in names)
    print('functions', sorted(names))
    print('members', sorted(set(re.findall(r'(?:rtwdev|hal|dm|dm_info|dpk_info|txgapk)->[a-zA-Z0-9_.]+', text))))
    print('calls', sorted(set(re.findall(r'\b(rtw_[a-zA-Z0-9_]+)\(', text))))
