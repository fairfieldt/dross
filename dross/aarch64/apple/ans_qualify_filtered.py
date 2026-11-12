#!/usr/bin/env python3
"""Offline technical ADT qualification only. No device imports, payload or live reads."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import dcp_handoff as h

PIN='cf37927d6bf47c502136e7d2c9e61f946b0b8745'
DTB='b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577'
PATHS={'/','/arm-io','/arm-io/ans','/arm-io/sart-ans','/arm-io/pmgr','/arm-io/aic'}
PROPS={'#address-cells','#size-cells','#interrupt-cells','AAPL,phandle','reg','ranges',
       'interrupt-parent','interrupts','clock-gates','clock-ids','power-gates','nvme-secure-bar'}

def raw(props,key,limit=4096):
    s=props.get(key)
    h.require(type(s) is str and len(s)<=limit*2 and len(s)%2==0,'filtered-property')
    try:return bytes.fromhex(s)
    except ValueError:raise h.Invalid('filtered-hex') from None

def words(props,key):
    d=raw(props,key);h.require(len(d)%4==0,'filtered-cells')
    return list(struct.unpack('<'+'I'*(len(d)//4),d))

def qualify(value,dtb):
    h.require(value.get('schema')==1 and value.get('kind')=='ans-filtered-native57-adt' and
              value.get('board')=={'model':'Mac14,2','target':'J413'} and value.get('m1n1_revision')==PIN,
              'filtered-identity')
    h.require(value.get('current_live_state') is False and value.get('ownership_open') is False and
              value.get('fdt_supplied') is False,'historical-only')
    h.require(type(value.get('nodes')) is list and len(value['nodes'])==len(PATHS),'filtered-nodes')
    nodes={}
    for node in value['nodes']:
        h.require(set(node)=={'path','properties'} and node['path'] in PATHS and node['path'] not in nodes,
                  'filtered-path')
        p=node['properties'];h.require(type(p) is dict and set(p)<=PROPS,'filtered-property-scope')
        for key in p:raw(p,key)
        nodes[node['path']]=p
    for p in [nodes['/'],nodes['/arm-io']]:
        h.require(words(p,'#address-cells')==[2] and words(p,'#size-cells')==[2],'filtered-cell-width')
    h.require(words(nodes['/arm-io/aic'],'#interrupt-cells')==[1] and words(nodes['/arm-io/aic'],'#address-cells')==[0],'aic-cells')
    ids=[words(p,'AAPL,phandle') for p in nodes.values()]
    h.require(all(len(i)==1 and 0<i[0]<0xffffffff for i in ids) and len({i[0] for i in ids})==len(ids),'filtered-identities')
    ranges=raw(nodes['/arm-io'],'ranges');h.require(len(ranges)%24==0 and len(ranges)<=24*32,'filtered-ranges')
    spans=list(struct.iter_unpack('<QQQ',ranges))
    for child,parent,size in spans:h.extent(child,size);h.extent(parent,size)
    def regs(path,selected):
        d=raw(nodes[path],'reg');h.require(len(d)%16==0 and len(d)<=16*96,'filtered-reg')
        out=[]
        for index,(address,size) in enumerate(struct.iter_unpack('<QQ',d)):
            if index not in selected:out.append(None);continue
            if address==size==0:out.append(None);continue
            h.extent(address,size)
            matches=[r for r in spans if r[0]<=address and address+size<=r[0]+r[2]]
            translated={p+address-c for c,p,_ in matches}
            h.require(len(translated)==1,'untranslated-crossing-or-conflicting-register')
            out.append((translated.pop(),size))
        return out
    ans=regs('/arm-io/ans',{0,3});sart=regs('/arm-io/sart-ans',{0});pmgr=regs('/arm-io/pmgr',{0});aic=regs('/arm-io/aic',{0})
    h.require(len(ans)==7 and ans[2] is None and len(sart)==1 and len(aic)==1 and
              'nvme-secure-bar' not in nodes['/arm-io/ans'],'ans2-generation')
    irq=words(nodes['/arm-io/ans'],'interrupts')
    h.require(irq==[718,717,720,719,724] and
              words(nodes['/arm-io/ans'],'interrupt-parent')==words(nodes['/arm-io/aic'],'AAPL,phandle'), 'ans-irq-role')
    h.require(words(nodes['/arm-io/ans'],'clock-gates')==[125] and
              words(nodes['/arm-io/ans'],'power-gates')==[125] and
              words(nodes['/arm-io/ans'],'clock-ids')==[333,332,334],'ans-clock-identifiers')
    h.require(hashlib.sha256(dtb).hexdigest()==DTB,'canonical-dtb-pin')
    fdt=h.parse_fdt(dtb)
    def fdtregs(path):
        n=fdt.find(path);h.require(n is not None,'canonical-node');d=n.props.get('reg',b'')
        h.require(len(d)%16==0,'canonical-reg')
        return list(struct.iter_unpack('>QQ',d))
    nv=fdtregs('/soc/nvme@27bcc0000');sa=fdtregs('/soc/sart@27bc50000')
    mb=fdtregs('/soc/mbox@277408000')
    h.require(nv==[(0x27bcc0000,0x40000),(0x277400000,0x4000)] and sa==[(0x27bc50000,0x10000)] and
              mb==[(0x277408000,0x4000)],'canonical-roles')
    roles={'nvme':ans[3],'asc':ans[0],'sart':sart[0],'pmgr':pmgr[0],'aic':aic[0]}
    for name,base in [('nvme',nv[0][0]),('asc',nv[1][0]),('sart',sa[0][0]),('pmgr',0x23b700000),('aic',0x23b0c0000)]:
        h.require(roles[name] is not None and roles[name][0]==base,'translated-role-base')
    mailbox=(ans[0][0]+0x8000,0x4000)
    h.require(mailbox==mb[0] and mailbox[0]+mailbox[1]<=sum(ans[0]),'asc-mailbox-subview')
    pages=[('control',nv[0][0]),('boot',nv[0][0]+0x1000),('asc',nv[1][0]),('sart',sa[0][0])]
    for name,base in pages:
        role=roles['nvme' if name in ['control','boot'] else name]
        canonical=nv[0] if name in ['control','boot'] else nv[1] if name=='asc' else sa[0]
        h.require(role[0]<=base and base+4096<=sum(role) and canonical[0]<=base and base+4096<=sum(canonical),'probe-page-intersection')
    return {'schema':1,'kind':'historical-ans2-role-qualification','roles':roles,'mailbox_excluded':mailbox,
            'pages':pages,'adt_sha256_claim':value.get('claimed_snapshot_sha256'),
            'clock_identifiers':[333,332,334],'clock_state':'unobserved','power_state':'unobserved',
            'custody':'unestablished','same_boot_fdt_adt_binding':'absent','ownership_open':False,
            'canonical_dtb_sha256':DTB}

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--filtered',type=Path,required=True)
    parser.add_argument('--canonical-dtb',type=Path,required=True)
    parser.add_argument('--private-out',type=Path,required=True)
    a=parser.parse_args()
    try:
        with a.filtered.open('rb') as f:d=f.read(32769)
        h.require(len(d)<=32768,'filtered-budget')
        with a.canonical_dtb.open('rb') as f:dtb=f.read((2<<20)+1)
        h.require(len(dtb)<=2<<20,'canonical-budget')
        result=qualify(json.loads(d),dtb)
        result['filtered_input_sha256']=hashlib.sha256(d).hexdigest()
        fd=os.open(a.private_out,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
        with os.fdopen(fd,'w') as f:json.dump(result,f,indent=2);f.write('\n')
    except Exception:
        print('{"qualification":"rejected","ownership_open":false}')
        return 1
    print('{"qualification":"historical-roles-only","ownership_open":false,"live_access_admitted":false}')
    return 0
if __name__=='__main__':raise SystemExit(main())
