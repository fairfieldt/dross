#!/usr/bin/env python3
"""Owned-cache source check and compiled CPU packed-layout model; no hardware."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile
import sys
sys.dont_write_bytecode=True


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--m1n1',type=Path,required=True);p.add_argument('--build-dir',type=Path,required=True);a=p.parse_args()
    pins=json.loads(Path(__file__).with_name('dcp-sidecar-sources.json').read_text());texts={}
    assert hashlib.sha256(Path(__file__).with_name('dcp_sidecar.py').read_bytes()).hexdigest()==pins['filter_sha256']
    for name,item in pins['sources'].items():
        raw=(a.m1n1/name).read_bytes();assert hashlib.sha256(raw).hexdigest()==item['sha256'];texts[name]=raw.decode()
    assert 'ram_base = ALIGN_DOWN(cur_boot_args.phys_base, BIT(32));' in texts['src/memory.c']
    assert 'uint64_t event;' in texts['src/aic.h']
    assert '"aic-iack-offset", &aic->regs.event' in texts['src/aic.c']
    assert 'u32 config_base;' in texts['src/aic.c'] and 'int32_t cap0_offset' in texts['src/aic.c']
    assert 'dart_init_adt(cfg->dcp_dart, 0, sid, true)' in texts['src/dcp.c']
    assert '.sid_count = 256' in texts['src/dart.c'] and '.sid_count = 32' in texts['src/dart.c']
    body=re.search(r'struct pmgr_device \{.*?\n\} PACKED;',texts['src/pmgr.c'],re.S)[0]
    wrapper='''#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
typedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32;
#define PACKED __attribute__((packed))
'''+body+'''
int main(void) {
 struct pmgr_device d; memset(&d,0,sizeof(d));
 d.group_and_offset.group=0xab; d.group_and_offset.offset=0x123456;
 unsigned char *b=(unsigned char*)&d;
 printf("%zu %zu %zu %zu %zu %zu %zu %02x%02x%02x%02x\\n",sizeof(d),
 offsetof(struct pmgr_device,id1),offsetof(struct pmgr_device,id2),
 offsetof(struct pmgr_device,u16id),offsetof(struct pmgr_device,addr_offset),
 offsetof(struct pmgr_device,psreg_idx),offsetof(struct pmgr_device,group_and_offset),
 b[16],b[17],b[18],b[19]);
 return 0;
}
'''
    a.build_dir.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(dir=a.build_dir) as temporary:
        temporary=Path(temporary);source=temporary/'model.c';exe=temporary/'model';source.write_text(wrapper)
        subprocess.run(['cc','-std=c11','-Wall','-Werror',str(source),'-o',str(exe)],check=True)
        result=subprocess.check_output([str(exe)],text=True).strip()
        assert result=='48 3 26 4 10 11 16 563412ab',result
    sys.path.insert(0,str(a.m1n1.resolve()/'proxyclient'))
    from m1n1.tgtypes import BootArgs_r1,BootArgs_r2,BootArgs_r3
    for kind,size in [(BootArgs_r1,384),(BootArgs_r2,736),(BootArgs_r3,1152)]:
        assert kind.sizeof()==size
        offsets={};at=0
        for field in kind.subcons:
            if field.name:offsets[field.name]=at
            at+=field.sizeof()
        assert offsets['phys_base']==16 and offsets['mem_size']==24 and offsets['mem_size_actual']==size-8
    assert 'device->addr_offset << 3' in texts['src/pmgr.c']
    assert 'reg_offset = pmgr_ps_regs[3 * idx + 1]' in texts['src/pmgr.c']
    print('Owned pinned sources/filter hash verified; compiled packed48 PMGR layout, group-byte and offset model passed; AIC uint64 ack and BootArgs RAM-field layouts confirmed.')


if __name__=='__main__':main()
