#!/usr/bin/env python3
"""Pinned host chainloader with RAM-only setup, one last-moment watchdog arm, P_VECTOR only.

Root invokes this via run-standalone-ram.py. Importing this module performs no I/O.
"""
import argparse
import json
import os
from pathlib import Path
import runpy
import sys
import time
import types
from ram_guard import arm,timer,sha,reset_panic_counter,CHAINLOAD_SHA,BASE


def relocate_adt_in_stream(utils,interface,bootmem,align):
    """The 325MB destination may cover the old ADT. Preserve it in the same copy stream.

    Stock chainload only moves firmware blobs, and pushes its ADT back to the old
    address. These wrappers reserve a bounded ADT tail and redirect that RAM write;
    the pinned copy stub, firmware copying and BootArgs layouts stay unchanged.
    """
    original_find,original_copy=bootmem.find_boot_blobs,bootmem.copy_boot_blobs
    state={}
    def find(properties,names,base):
        blobs,end=original_find(properties,names,base)
        size=utils.ba.devtree_size
        if not 0<size<=16*1024*1024:raise ValueError('bounded live ADT required')
        reserve=align(size+16384)
        address=(utils.ba.devtree-utils.ba.virt_base+utils.ba.phys_base)&((1<<64)-1)
        state.update(offset=end,reserve=reserve)
        return [*blobs,('DrossADT',address,reserve,end)],end+reserve
    def copy(proxy,blobs):
        selected=[entry for entry in blobs if entry[0]=='DrossADT']
        if len(selected)!=1:raise ValueError('exactly one owned ADT tail required')
        state['staging']=selected[0][3]
        original_copy(proxy,[entry for entry in blobs if entry[0]!='DrossADT'])
    def push():
        data=utils.adt.build()
        if len(data)>state['reserve']:raise ValueError('ADT tail overflow')
        interface.writemem(state['staging'],data+bytes(state['reserve']-len(data)))
        utils.ba.devtree=(utils.base+state['offset']-utils.ba.phys_base+utils.ba.virt_base)&((1<<64)-1)
        utils.ba.devtree_size=len(data)
    bootmem.find_boot_blobs=find;bootmem.copy_boot_blobs=copy;utils.push_adt=push
    return state


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--tools',type=Path,required=True);p.add_argument('--payload',type=Path,required=True);p.add_argument('--expected-sha',required=True);p.add_argument('--port',required=True);p.add_argument('--armed',type=Path,required=True);p.add_argument('--set-panic-count',type=int,choices=(1,),help='test only: after clearing, set the count to 1, as one failed start leaves it, for stage 1 trial tests');a=p.parse_args()
    source=a.tools/'vendor/m1n1';chain=source/'proxyclient/tools/chainload.py'
    if sha(chain.read_bytes())!=CHAINLOAD_SHA or a.armed.exists():raise ValueError('pin/new arm receipt required')
    frozen=a.payload.read_bytes()
    if sha(frozen)!=a.expected_sha:raise ValueError('frozen payload hash mismatch before any device operation')
    os.environ['LLDDIR']=json.loads((a.tools/'host-tools.json').read_text())['proxy_linker_dir']
    os.environ['M1N1DEVICE']=a.port;sys.path.insert(0,str(source/'proxyclient'))
    from m1n1.proxy import UartInterface,M1N1Proxy,ProxyCommandError,IODEV
    from m1n1.proxyutils import ProxyUtils
    from m1n1.utils import align
    iface=UartInterface(a.port);proxy=M1N1Proxy(iface,debug=False);iface.nop()
    if proxy.iodev_whoami()==IODEV.UART:raise ValueError('USB proxy required; no UART baud/clock adjustment')
    iface.dev.timeout=3
    utils=ProxyUtils(proxy)
    if utils.ba.revision not in (1,2,3):raise ValueError('unsupported pinned BootArgs revision')
    from m1n1 import bootmem
    adt_layout=relocate_adt_in_stream(utils,iface,bootmem,align)
    base,_=utils.adt['/arm-io/wdt'].get_reg(0)
    if base!=BASE or proxy.get_chipid()!=0x8112:raise ValueError('J413 watchdog identity mismatch')
    # Stock setup clears the PMU panic counter on every proxy session. Without that, consecutive watchdog
    # resets from these RAM boots sent hallow to Recovery Assistant on 2026-11-12. Clear it here, before dispatch.
    from m1n1.hw.pmu import PMU
    counter=reset_panic_counter(PMU(utils))
    if a.set_panic_count:
        pmu=PMU(utils)
        # One failed start's worth, for a stage 1 trial test, which must read and clear it before loading.
        at=pmu.node.info_leg__scrpad[0]+2;pmu.spmi.write8(pmu.reg,at,a.set_panic_count)
        counter['set']=pmu.spmi.read8(pmu.reg,at)
        if counter['set']!=a.set_panic_count:raise ValueError('PMU panic counter could not be set for the test')
    # Stock setup is still not imported: this client supplies only what the pinned chainload.py uses.
    setup=types.ModuleType('m1n1.setup')
    setup.__dict__.update(iface=iface,p=proxy,u=utils,align=align,IODEV=IODEV,ProxyCommandError=ProxyCommandError)
    sys.modules['m1n1.setup']=setup
    def vector(address,*args,**kwargs):
        if kwargs or len(args)!=4:raise ValueError('unexpected pinned raw chainload call')
        if not (args[2]==utils.base and args[1]>utils.base and args[3]%16==0 and address>=args[1]+args[3]):raise ValueError('pinned forward-copy layout violated')
        if not (args[1]<=adt_layout['staging'] and adt_layout['staging']+adt_layout['reserve']<=args[1]+args[3]):raise ValueError('live ADT is not protected inside copy stream')
        sample=arm(proxy);started=time.monotonic()
        a.armed.write_text(json.dumps({'monotonic':started,'timer':sample,'panic_counter':counter,'payload_sha256':a.expected_sha,'operation':'P_VECTOR only; no reload wait/NOP or legacy call fallback','adt_copy_layout':adt_layout},indent=2)+'\n')
        # Exactly the pinned raw-copy stub and arguments. No wait_boot(): automatic payload
        # execution is not a returning proxy session, and a later reset is not boot success.
        proxy.request(proxy.P_VECTOR,address,*args)
        raise SystemExit(0)
    proxy.reload=vector
    sys.argv=[str(chain),'-r',str(a.payload),'dross-ram-qualification']
    original_read=Path.read_bytes
    def frozen_read(path):
        return frozen if path.resolve()==a.payload.resolve() else original_read(path)
    Path.read_bytes=frozen_read
    try:runpy.run_path(str(chain),run_name='__main__')
    finally:
        Path.read_bytes=original_read
        iface.dev.close()

if __name__=='__main__':main()
