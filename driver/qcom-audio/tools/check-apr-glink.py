#!/usr/bin/env python3
"""Compare the real R11 APR OPEN/20-intent C path with the shared Rust engine.

Kernel allocation, SRCU and FIFO output are instrumented; no hardware executes.
The original functions and source constants are compiled without rewriting them.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser()
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--tal-header', type=Path, required=True)
p.add_argument('--wcn-library', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
a.out.mkdir(parents=True, exist_ok=True)
pins = json.loads((root / 'driver/qcom-audio/ADSP-LPASS.json').read_text())['source']
pins = {row['path']: row['sha256'] for row in pins}
inputs = {}

def pinned(path, expected):
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    assert digest == expected, (str(path), digest)
    inputs[str(path)] = digest
    return data.decode()

smem_name = 'r11-smem/drivers/soc/qcom/glink_smem_native_xprt.c'
tal_name = 'r11-wire/ipc/apr_tal_glink.c'
smem = pinned(a.reference / smem_name, pins[smem_name])
tal = pinned(a.reference / tal_name, pins[tal_name])
header = pinned(a.tal_header, '2e91468e190ae79af30ccb3ade3e44209e4155ecfeeba35697b628acbd6d793e')

def function(text, name):
    match = re.search(r'(?m)^(?:static )?int ' + name + r'\(', text)
    assert match, name
    begin = text.index('{', match.start())
    depth = 1
    end = begin + 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[match.start():end]

source = r'''
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <stdbool.h>
#include <errno.h>
#include <limits.h>
#define OPEN_CMD 2
#define RX_INTENT_CMD 5
#define FIFO_ALIGNMENT 8
#define GFP_KERNEL 0
#define ALIGN(n,a) (((n)+(a)-1)&~((a)-1))
#define container_of(p,t,m) ((t*)((char*)(p)-offsetof(t,m)))
#define pr_err(...) ((void)0)
#define GLINK_ERR(...) ((void)0)
#define SMEM_IPC_LOG(...) ((void)0)
struct glink_transport_if {int unused;};
struct edge_info {struct glink_transport_if xprt_if;int use_ref;bool in_ssr,intentless;};
struct apr_svc_ch_dev {void *handle;};
static struct edge_info edge;
static int srcu_read_lock(int *p){(void)p;return 0;}
static void srcu_read_unlock(int *p,int n){(void)p;(void)n;}
static void *kzalloc(size_t n,int f){(void)f;return calloc(1,n);}
static void kfree(void *p){free(p);}
static void fifo_tx(struct edge_info *e,const void *p,size_t n){(void)e;if(fwrite(p,1,n,stdout)!=n)exit(9);}
'''
source += function(smem, 'tx_cmd_ch_open') + '\n'
source += function(smem, 'tx_cmd_local_rx_intent') + '\n'
source += r'''
static int glink_queue_rx_intent(void *handle,void *priv,uint32_t size){
    static uint32_t next=1;(void)priv;
    return tx_cmd_local_rx_intent(handle,1,size,next++);
}
'''
source += function(tal, 'apr_tal_rx_intents_config') + '\n'
for name in ['APR_DEFAULT_NUM_OF_INTENTS', 'APR_MAX_BUF']:
    # First APR_MAX_BUF branch is the actual APRv2/v3 GLINK branch (512).
    match = re.search(r'(?m)^#define\s+' + name + r'\s+(\d+)\s*$', header)
    assert match, name
    source += '#define ' + name + ' ' + match[1] + '\n'
assert '"apr_audio_svc"' in tal
source += r'''
int main(void){
    struct apr_svc_ch_dev ch={.handle=&edge.xprt_if};
    if(tx_cmd_ch_open(&edge.xprt_if,1,"apr_audio_svc",0))return 1;
    return apr_tal_rx_intents_config(&ch,APR_DEFAULT_NUM_OF_INTENTS,APR_MAX_BUF);
}
'''
c = a.out / 'oracle.c'
c.write_text(source)
subprocess.run(['cc', '-std=c11', '-Werror', '-Wno-unused-parameter', str(c), '-o', str(a.out/'oracle')], check=True)
original = subprocess.check_output([str(a.out/'oracle')])
runner = a.out / 'runner.rs'
runner.write_text(r'''
use std::io::Write;
use wcn3990::glink::{Endpoint,Header};
fn c(command:u16,channel:u16,value:u32)->Vec<u8>{Header{command,channel,value}.encode()}
fn main(){let mut e=Endpoint::apr_audio(1).unwrap();e.begin().unwrap();
let mut out=std::io::stdout();for b in e.receive(&c(1,1,1)).unwrap().transmit{out.write_all(&b).unwrap();}
let mut open=c(2,7,14);open.extend_from_slice(b"apr_audio_svc\0");open.resize(24,0);e.receive(&open).unwrap();
for b in e.receive(&c(4,1,0)).unwrap().transmit{out.write_all(&b).unwrap();}}
''')
subprocess.run(['rustc', '--edition=2024', str(runner), '--extern', 'wcn3990='+str(a.wcn_library), '-L', 'dependency='+str(a.wcn_library.parent), '-o', str(a.out/'runner')], check=True)
actual = subprocess.check_output([str(a.out/'runner')])
assert original == actual and len(actual) == 344
report = {'result': 'PASS', 'wire_bytes': len(actual), 'wire_sha256': hashlib.sha256(actual).hexdigest(),
          'original_functions': ['tx_cmd_ch_open', 'tx_cmd_local_rx_intent', 'apr_tal_rx_intents_config'],
          'inputs': inputs, 'scope': 'Exact original C/Rust APR OPEN and 20 x 512 receive-intent frames; host instrumentation only, no native ownership or hardware proof.'}
(a.out/'report.json').write_text(json.dumps(report, indent=2)+'\n')
print(json.dumps(report, indent=2))
