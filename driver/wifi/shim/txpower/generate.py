#!/usr/bin/env python3
"""Select complete unchanged rtw88 power functions/tables into a pure TU."""
from pathlib import Path
import re
import sys

root = Path(__file__).resolve().parents[2]
linux = root / 'linux'


def end_block(text, start):
    tokens = re.compile(r'/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|[{}]', re.S)
    depth = 0
    for token in tokens.finditer(text, start):
        if token.group() == '{':
            depth += 1
        elif token.group() == '}':
            depth -= 1
            if depth == 0:
                return token.end()
    raise ValueError('unterminated source block')


def declaration(source, pattern):
    match = re.search(pattern, source, re.M)
    if match is None:
        raise ValueError(f'missing declaration {pattern}')
    return source[match.start():end_block(source, match.end() - 1)] + ';'


def functions(source):
    pattern = re.compile(r'^(?:static\s+)?(?:void|bool|u8|s8|u32|int|size_t)\s+([a-zA-Z_][a-zA-Z_0-9]*)\([^;{]*\)\s*\{', re.M)
    for match in pattern.finditer(source):
        yield match.group(1), match.start(), source[match.start():end_block(source, match.end() - 1)]


def select_functions(filename, names):
    source = (linux / filename).read_text()
    found = set()
    result = []
    for name, offset, body in functions(source):
        if name in names:
            found.add(name)
            result += [f'#line {source.count(chr(10), 0, offset) + 1} "linux/{filename}"', body]
    if found != names:
        raise ValueError(f'{filename} missing functions {names - found}')
    return result


main = (linux / 'main.h').read_text()
phy = (linux / 'phy.c').read_text()
phy_h = (linux / 'phy.h').read_text()
sar_h = (linux / 'sar.h').read_text()
regd = (linux / 'regd.c').read_text()
tables = (linux / 'rtw8822c_table.c').read_text()

result = ['/* Generated from unchanged Linux sources; see PROVENANCE.md. */', '#include "types.h"']
for name in ['rtw_bandwidth', 'rtw_rate_section', 'rtw_trx_desc_rate', 'rtw_regulatory_domains', 'rtw_sar_sources', 'rtw_sar_bands']:
    result.append(declaration(main, rf'^enum {name}\s*\{{'))
for name in ['rtw_2g_1s_pwr_idx_diff', 'rtw_2g_ns_pwr_idx_diff', 'rtw_2g_txpwr_idx', 'rtw_5g_ht_1s_pwr_idx_diff', 'rtw_5g_ht_ns_pwr_idx_diff', 'rtw_5g_ofdm_ns_pwr_idx_diff', 'rtw_5g_vht_ns_pwr_idx_diff', 'rtw_5g_txpwr_idx', 'rtw_txpwr_idx', 'rtw_sar']:
    # Keep the packed suffix on the efuse layout's complete declarations.
    match = re.search(rf'^struct {name}\s*\{{', main, re.M)
    assert match, name
    end = main.index(';', end_block(main, match.end() - 1)) + 1
    result.append(main[match.start():end])
result.insert(-1, declaration(main, r'^union rtw_sar_cfg\s*\{'))
for source, name in [(phy_h, 'rtw_txpwr_lmt_cfg_pair'), (phy_h, 'rtw_phy_pg_cfg_pair'), (phy_h, 'rtw_power_params'), (sar_h, 'rtw_sar_arg')]:
    result.append(declaration(source, rf'^struct {name}\s*\{{'))
result.append('#include "bridge.h"')

# Exact rate arrays and section membership, including sparse VHT rate IDs.
start = phy.index('const u8 rtw_cck_rates[]')
end = phy.index('enum rtw_phy_band_type')
result.append(phy[start:end])
result.append(declaration(phy, r'^enum rtw_phy_band_type\s*\{'))
result.append(declaration(phy, r'^static const u8 rtw_channel_idx_5g\[[^\n]+\s*=\s*\{'))
for name, typename in [('rtw8822c_bb_pg_type0', 'rtw_phy_pg_cfg_pair'), ('rtw8822c_txpwr_lmt_type5', 'rtw_txpwr_lmt_cfg_pair')]:
    result.append(declaration(tables, rf'^static const struct {typename} {name}\[\]\s*=\s*\{{'))
result.append(declaration(regd, r'^struct rtw_regd_alternative_t\s*\{'))
result.append('#define DECL_REGD_ALT(_regd, _regd_alt) [(_regd)] = {.set = true, .alt = (_regd_alt)}')
result.append(declaration(regd, r'^static const struct rtw_regd_alternative_t\s+rtw_regd_alt\[[^\n]+\s*=\s*\{'))
result += select_functions('regd.c', {'rtw_regd_has_alt'})
result += select_functions('sar.c', {'rtw_query_sar'})

phy_functions = {
    'tbl_to_dec_pwr_by_rate', 'rtw_phy_get_rate_values_of_txpwr_by_rate',
    'rtw_phy_store_tx_power_by_rate', 'rtw_parse_tbl_bb_pg', 'rtw_channel_to_idx',
    'rtw_phy_set_tx_power_limit', 'rtw_xref_5g_txpwr_lmt', 'rtw_xref_txpwr_lmt_by_rs',
    'rtw_xref_5g_txpwr_lmt_by_ch', 'rtw_xref_txpwr_lmt_by_bw', 'rtw_xref_txpwr_lmt',
    '__cfg_txpwr_lmt_by_alt', 'rtw_cfg_txpwr_lmt_by_alt', 'rtw_parse_tbl_txpwr_lmt',
    'rtw_get_channel_group', 'rtw_phy_get_dis_dpd_by_rate_diff',
    'rtw_phy_get_2g_tx_power_index', 'rtw_phy_get_5g_tx_power_index',
    'rtw_phy_rate_to_rate_section', 'rtw_phy_get_tx_power_limit',
    'rtw_phy_get_tx_power_sar', 'rtw_get_tx_power_params', 'rtw_phy_get_tx_power_index',
    'rtw_phy_tx_power_by_rate_config_by_path', 'rtw_phy_tx_power_by_rate_config',
    '__rtw_phy_tx_power_limit_config', 'rtw_phy_tx_power_limit_config',
    'rtw_phy_init_tx_power_limit', 'rtw_phy_init_tx_power',
}
result.append('#define bcd_to_dec_pwr_by_rate(val, i) bcd2bin(val >> (i * 8))')
result += select_functions('phy.c', phy_functions)
result += select_functions('rtw8822c.c', {'rtw8822c_set_write_tx_power_ref', 'rtw8822c_set_tx_power_diff', 'rtw8822c_set_tx_power_index'})
result += ['#line 1 "shim/txpower/entry.c"', (root / 'shim/txpower/entry.c').read_text()]
Path(sys.argv[1]).write_text('\n\n'.join(result) + '\n')
