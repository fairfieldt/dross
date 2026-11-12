#!/usr/bin/env python3
"""Host-only differential checks against pinned definitions and source DTB."""
import argparse
import hashlib
import json
import io
from pathlib import Path
import sys
sys.dont_write_bytecode = True
from test_dcp_handoff import m, fixture, allocation_fixture, boot, RAM, fdt


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--m1n1',required=True,type=Path)
    parser.add_argument('--linux-dt',required=True,type=Path)
    parser.add_argument('--base-dtb',required=True,type=Path)
    args=parser.parse_args()
    manifest=json.loads(Path(__file__).with_name('dcp-handoff-sources.json').read_text())
    for name,root in [('m1n1',args.m1n1),('linux',args.linux_dt)]:
        for relative,expected in manifest[name].items():
            assert hashlib.sha256((root/relative).read_bytes()).hexdigest()==expected, relative
    sys.path.insert(0,str(args.m1n1/'proxyclient'))
    from m1n1.tgtypes import BootArgs_r1, BootArgs_r2, BootArgs_r3
    from m1n1.adt import ADTNodeStruct
    raw=fixture()
    for revision,kind in enumerate([BootArgs_r1,BootArgs_r2,BootArgs_r3],1):
        assert kind.sizeof()==m.BOOT_SIZES[revision]
        vector=boot(raw,revision);parsed=kind.parse(vector)
        ours=m.boot_metadata(vector,revision,m.ram_ranges(RAM))
        assert ours['adt']==[parsed.devtree-parsed.virt_base+parsed.phys_base,parsed.devtree_size]
        assert ours['framebuffer']['stride']==parsed.video.stride
        assert ours['ram'][1]==parsed.mem_size_actual
    # Independent pinned Construct wire parser, no setup/ProxyUtils/ASC imports.
    parsed=ADTNodeStruct.parse(raw);flattened={}
    def walk(node,parent='',depth=0):
        props={p.name:p.value for p in node.properties}
        path='/' if depth==0 else parent.rstrip('/')+'/'+props['name'][:-1].decode()
        flattened[path]=props
        for child in node.children:walk(child,path,depth+1)
    walk(parsed)
    assert flattened==m.parse_adt(raw)
    # Match the pinned CLI's rebuilt-prefix + all-zero remainder policy using
    # only a synthetic allocation with the reported native lengths.
    padded=allocation_fixture()
    stream=io.BytesIO(padded)
    tree=ADTNodeStruct.parse_stream(stream)
    structural=stream.tell()
    rebuilt=ADTNodeStruct.build(tree)
    assert structural==374804 and len(padded)==376832
    assert rebuilt==padded[:len(rebuilt)]
    assert padded[len(rebuilt):]==bytes(len(padded)-len(rebuilt))
    assert m.parse_adt(padded)==m.parse_adt(rebuilt)
    corrupted=padded[:-1]+b'\x01'
    try:m.parse_adt(corrupted)
    except m.Invalid:pass
    else:raise AssertionError('nonzero ADT suffix accepted')

    data=args.base_dtb.read_bytes()
    assert len(data)==manifest['source_fixture']['bytes']
    assert hashlib.sha256(data).hexdigest()==manifest['source_fixture']['sha256']
    boot_meta=m.boot_metadata(boot(raw),3,m.ram_ranges(RAM))
    result=m.describe(boot_meta,raw,data)
    assert not result['fdt_internal_dcp_present']
    assert result['adt_internal_dcp_present'] and not result['ownership_open']
    assert result['next_step']=='offline-typed-descriptor-enrichment'
    assert 'm1n1.setup' not in sys.modules
    assert 'm1n1.proxyutils' not in sys.modules
    print('Pinned BootArgs r1/r2/r3, ADT wire format/zero allocation suffix and unpersonalized Linux DTB checks passed; ownership closed.')


if __name__=='__main__':main()
