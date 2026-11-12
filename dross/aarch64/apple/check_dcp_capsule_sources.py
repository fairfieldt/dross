#!/usr/bin/env python3
"""CPU-only qualification of pinned source-consumer bindings; no device imports."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import dcp_capsule as m


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--m1n1',type=Path,required=True);a=p.parse_args()
    manifest=json.loads(Path(__file__).with_name('dcp-capsule-sources.json').read_text())
    texts={}
    for path,item in manifest['sources'].items():
        raw=(a.m1n1/path).read_bytes();assert hashlib.sha256(raw).hexdigest()==item['sha256']
        texts[path]=raw.decode()
    asc=texts['src/asc.c']
    assert re.search(r'adt_get_reg\(adt, asc_path, "reg", 0,',asc)
    assert 'asc->cpu_base = base;' in asc and 'asc->base = base + 0x8000;' in asc
    def define(name):return int(re.search(r'#define '+name+r'\s+(0x[0-9a-fA-F]+)',asc)[1],16)
    assert m.ASC_SUBREGIONS[0]=={'role':'asc-cpu-control','offset':define('ASC_CPU_CONTROL'),'bytes':4}
    assert m.ASC_SUBREGIONS[1]['offset']==0x8000
    assert m.ASC_SUBREGIONS[1]['bytes']==define('ASC_MBOX_I2A_RECV1')+8
    dcp=texts['src/dcp.c']
    assert 'dcp->asc = asc_init(cfg->dcp);' in dcp
    assert 'adt_first_child_offset(adt, dart_node)' in dcp
    assert '"reg", &sid' in dcp
    assert 'dart_init_adt(cfg->dcp_dart, 0, sid, true)' in dcp
    assert 'dart_init_adt(cfg->disp_dart, 0, 0, true)' in dcp
    pmgr=texts['src/pmgr.h'];assert '#define PMGR_DEVICE_ID GENMASK(15, 0)' in pmgr
    assert '#define PMGR_DIE_ID    GENMASK(31, 28)' in pmgr
    assert '"clock-gates", n_devices' in texts['src/pmgr.c']
    assert '"ps-regs"' in texts['src/pmgr.c'] and '"devices"' in texts['src/pmgr.c']
    print('Pinned ASC reg0/+0x8000 envelope, DART instance/child-SID dependencies and PMGR gate masks verified; no hardware imported.')


if __name__=='__main__':main()
