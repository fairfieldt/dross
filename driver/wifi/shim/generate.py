#!/usr/bin/env python3
"""Extract unmodified upstream function/array bodies into one freestanding TU.
No rewritten upstream file or search/replace patch is part of the build.
"""
from pathlib import Path
import re,sys
root=Path(__file__).resolve().parent.parent
chip=(root/'linux/rtw8822c.c').read_text()
tables=(root/'linux/rtw8822c_table.c').read_text()
def block_end(text,start):
    # Delimiters inside comments/strings do not count as C braces.
    pattern=re.compile(r'/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|[{}]',re.S)
    depth=0
    for token in pattern.finditer(text,start):
        if token.group()=='{':depth+=1
        elif token.group()=='}':
            depth-=1
            if depth==0:return token.end()
    raise ValueError('unterminated C block')
def functions(text):
    out=[]
    pattern=re.compile(r'^(?:static )?(?:[a-zA-Z_][a-zA-Z_0-9]*[ \t]+)+(?:\*\s*)?([a-zA-Z_][a-zA-Z_0-9]*)\([^;{]*\)\s*\{',re.M)
    for match in pattern.finditer(text):
        end=block_end(text,match.end()-1)
        out.append((match.group(1),match.start(),text[match.start():end]))
    return out
all_functions=functions(chip)
selected=[]
for name,offset,body in all_functions:
    # Full DACK, X2 and efuse trim subgraph, then chip MAC/channel/path setup.
    if (name=='rtw8822c_header_file_init' or name=='rtw8822c_bb_reset'
        or chip.index('static void rtw8822c_dac_backup_reg')<=offset<chip.index('static void rtw8822c_rfk_handshake')
        or name in ('rtw8822c_rf_init','rtw8822c_mac_init','rtw8822c_rstb_3wire','rtw8822c_set_channel_rf',
                    'rtw8822c_toggle_igi','rtw8822c_set_channel_bb','rtw8822c_set_channel')
        or name.startswith('rtw8822c_config_')):
        selected.append((name,offset,body))
# Do not pull unrelated later configuration functions if upstream adds some.
selected=[x for x in selected if x[1]<chip.index('static void query_phy_status_page0') or x[0]=='rtw8822c_rf_init']
def macros(text):
    result=[]
    lines=iter(text.splitlines())
    for line in lines:
        if not line.lstrip().startswith('#define'):continue
        value=[line]
        while value[-1].endswith('\\'):
            value.append(next(lines))
        result.append('\n'.join(value))
    return '\n'.join(result)
header='\n'.join(macros((root/'linux'/name).read_text()) for name in ['reg.h','rtw8822c.h','bf.h','mac.h'])
# The WLAN timing constants immediately precede the chip MAC init function.
header+='\n'+macros(chip[chip.index('#define WLAN_TXQ_RPT_EN'):chip.index('static int rtw8822c_mac_init')])
arrays=[]
for name in ['rtw8822c_mac','rtw8822c_bb','rtw8822c_agc','rtw8822c_rf_a','rtw8822c_rf_b','rtw8822c_array_mp_cal_init']:
    m=re.search(r'^static const u32 '+name+r'\[\]\s*=\s*\{',tables,re.M)
    assert m,name
    arrays.append(tables[m.start():block_end(tables,m.end()-1)]+';')
result=['/* Generated from unchanged Linux rtw88 sources; see PROVENANCE.md. */', '#include "bridge.h"',header]
for name in ['page_table_8822c','rqpn_table_8822c']:
    m=re.search(r'^static const struct [a-z_0-9]+ '+name+r'\[\]\s*=\s*\{',chip,re.M)
    assert m,name
    arrays.append(chip[m.start():block_end(chip,m.end()-1)]+';')
result+=arrays
result.append('#include "helpers.h"')
phy=(root/'linux/phy.c').read_text()
phy_names={'check_positive','rtw_parse_tbl_phy_cond','rtw_phy_cfg_mac','rtw_phy_cfg_agc','rtw_phy_cfg_bb','rtw_phy_cfg_rf'}
for name,offset,body in functions(phy):
    if name in phy_names:
        result.extend([f'#line {phy.count(chr(10),0,offset)+1} "linux/phy.c"',body])
mac=(root/'linux/mac.c').read_text()
mac_names={'rtw_set_channel_mac','txdma_queue_mapping','rtw_set_trx_fifo_info','__priority_queue_cfg','__priority_queue_cfg_legacy','priority_queue_cfg','init_h2c','rtw_init_trx_cfg','rtw_drv_info_cfg'}
for name,offset,body in functions(mac):
    if name in mac_names:
        result.extend([f'#line {mac.count(chr(10),0,offset)+1} "linux/mac.c"',body])
for name,offset,body in selected:
    line=chip.count('\n',0,offset)+1
    result.extend([f'#line {line} "linux/rtw8822c.c"',body])
result+=['#line 1 "shim/entry.c"',(root/'shim/entry.c').read_text()]
Path(sys.argv[1]).write_text('\n\n'.join(result))
if '--inventory' in sys.argv:
    text='\n'.join(body for _,_,body in selected)
    print([name for name,_,_ in selected])
    print('members:', sorted(set(re.findall(r'(?:dm_info|hal|rtwdev)->[a-zA-Z0-9_.]+',text))))
