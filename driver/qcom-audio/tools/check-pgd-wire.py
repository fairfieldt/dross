#!/usr/bin/env python3
"""Compare each off-check TX frame with the actual Linux v6.12 NGD encoder, offline.

check-pgd-wire.py LINUX_6_12_ROOT PGD_WIRE_EXECUTABLE. Neither implementation runs on a phone.
"""
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tempfile

root, rust = map(Path, sys.argv[1:])
def source(f, sha):
    data = (root / f).read_bytes()
    if hashlib.sha256(data).hexdigest() != sha:
        raise ValueError('wrong Linux v6.12 source: ' + f)
    return data.decode()

def span(s, start, end):
    a = s.index(start)
    return s[a:s.index(end, a)]

msg = source('drivers/slimbus/messaging.c', '6b3fb3a459e35908b3482fa79a6d00db97c6c65cc373705509c2ff038a90c2da')
h = source('drivers/slimbus/slimbus.h', '6becb12f4dad556073e514dac77ef9e2a1e512459db338088a8934837a04aab6')
ngd = source('drivers/slimbus/qcom-ngd-ctrl.c', '253ef04b9949163667fa3509b2db0327c241b2c42fb9df31b7ab400e9c270fb7')
api = source('include/linux/slimbus.h', '2f215ab8f8d9fe21b7ccf477cc585868b5d7c7035bf287e26a77de86a092ed84')
regs = source('include/linux/mfd/wcd934x/registers.h', '591af760ca1d92d562bc89736cee5d047e3b4054acddf7de070640eccfaa3ef8')
code = '''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
typedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32;
#define clamp(x,l,h) ((x)<(l)?(l):(x)>(h)?(h):(x))
#define ARRAY_SIZE(a) (sizeof(a)/sizeof(a[0]))
struct slim_val_inf {u8 *wbuf; int num_bytes; u16 start_offset;};
#define dev_dbg(...) ((void)0)
'''
code += '\n'.join(re.findall(r'^#define (?:SLIM_MSG_(?:MC_\w+|MT_CORE|DEST_LOGICALADDR)|WCD934X_(?:WINDOW_START|WINDOW_LENGTH|SEL_REGISTER))\s+0x?[\da-fA-F]+\s*$', api+h+regs, re.M)) + '\n'
# DEST_LOGICALADDR is written as decimal 0 in the header.
code += span(h, '#define SLIM_MSG_DEST_LOGICALADDR', '\n')+'\n'
code += span(h, 'struct slim_msg_txn {', '/* Frequently used')
code += span(h, '#define DEFINE_SLIM_LDEST_TXN', '#define DEFINE_SLIM_BCAST_TXN')
code += span(h, 'static inline bool slim_tid_txn', '#endif')
code += span(msg, 'static u16 slim_slicesize', '/**')
code += span(ngd, '#define SLIM_MSG_ASM_FIRST_WORD', '#define INIT_MX_RETRIES')
code += '''static u8 tid;
static void frame(u8 mc, u16 addr, u8 *value) {
struct slim_val_inf mi={value,1,addr}, *msg=&mi; u8 la=0x19,*puc;
'''
code += span(msg, 'DEFINE_SLIM_LDEST_TXN(txn_stack, mc, 6', ', sbdev->laddr')+', la, msg);\n'
code += 'struct slim_msg_txn *txn=&txn_stack; u16 sl; u32 words[2]={0}, *pbuf=words;\n'
code += span(msg, 'sl = slim_slicesize', 'return slim_do_transfer')
code += 'if (slim_tid_txn(txn->mt,txn->mc)) txn->tid=++tid;\n'
code += span(ngd, 'txn->rl--;', 'mutex_lock(&ctrl->tx_lock)')
code += '''fwrite(pbuf,1,txn->rl,stdout); }
int main(void) { unsigned int addr; int page=-1; while(scanf("%x",&addr)==1){
 if(addr/WCD934X_WINDOW_LENGTH!=page){u8 v=page=addr/WCD934X_WINDOW_LENGTH;
 frame(SLIM_MSG_MC_CHANGE_VALUE,WCD934X_SEL_REGISTER,&v);
 frame(SLIM_MSG_MC_REQUEST_VALUE,WCD934X_SEL_REGISTER,NULL);}
 frame(SLIM_MSG_MC_REQUEST_VALUE,WCD934X_WINDOW_START+addr%WCD934X_WINDOW_LENGTH,NULL);}return 0;}
'''
plan = [0x622, 0x623, 0x625, 0x626, *range(0x60e, 0x612), *range(0xa31, 0xac1, 16), 0x218, 0x219, 0x21a]
with tempfile.TemporaryDirectory() as d:
    exe = Path(d) / 'reference'
    subprocess.run(['cc', '-std=c99', '-x', 'c', '-', '-o', exe], input=code.encode(), check=True)
    expected = subprocess.check_output([exe], input=' '.join(f'{a:x}' for a in plan).encode())
actual = subprocess.check_output([rust.resolve()])
if len(expected) != 26*6 or expected != actual:
    sys.exit('NGD TX mismatch')
print('PASS: all 26 one-byte selector and configuration TXs match the Linux encoder byte for byte')
