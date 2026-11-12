#!/usr/bin/env python3
"""Private offline internal-DCP evidence capsule. No mappings or device operations."""
import argparse
import hashlib
import json
from pathlib import Path
import struct

from dcp_handoff import require
from dcp_resources import enrich,unique_object

# Source consumer layout, not an operational register access API.
ASC_SUBREGIONS = [
    {'role':'asc-cpu-control','offset':0x44,'bytes':4},
    {'role':'asc-mailbox-layout','offset':0x8000,'bytes':0x840},
]


def canonical(value):
    return json.dumps(value,sort_keys=True,separators=(',',':'),allow_nan=False)


def capsule(source,derived,input_sha256):
    expected=enrich(source)
    require(type(derived) is dict and set(derived)==set(expected)|{'input_sha256'},'derived-schema')
    require(derived['input_sha256']==input_sha256 and type(input_sha256) is str and
            len(input_sha256)==64 and all(c in '0123456789abcdef' for c in input_sha256),'derived-input-binding')
    require(canonical({k:derived[k] for k in expected})==canonical(expected),'stale-or-altered-enrichment')
    nodes={n['path']:{k:bytes.fromhex(v) for k,v in n['properties'].items()} for n in source['nodes']}
    dcp=next(p for p in ['/arm-io/dcp','/arm-io/dcp0'] if p in nodes)
    resources=expected['register_descriptions']
    bindings=[];assigned=set()
    profiles=[(dcp,'internal-dcp-asc','src/asc.c::asc_init'),
              ('/arm-io/dart-dcp' if dcp.endswith('/dcp') else '/arm-io/dart-dcp0',
               'dcp-dart-instance-zero','src/dcp.c::dcp_init / src/dart.c::dart_init_adt'),
              ('/arm-io/dart-disp0','display-dart-instance-zero','src/dcp.c::dcp_init / src/dart.c::dart_init_adt')]
    for path,role,reference in profiles:
        matches=[r for r in resources if r['node']==path and r.get('reg_index')==0]
        record={'role':role,'node':path,'reg_index':0,'source':reference,'io_rights':[],
                'evidence_status':'unresolved','not_live_state':True,
                'profile_selection':'source-internal-config-not-live-observation'}
        if len(matches)==1 and matches[0]['status']=='translated-description':
            r=matches[0]
            required=max(s['offset']+s['bytes'] for s in ASC_SUBREGIONS) if role=='internal-dcp-asc' else 1
            if r['bytes']>=required:
                record.update(evidence_status='source-consumer-description',register=r)
                assigned.add((path,0))
                if role=='internal-dcp-asc':record['source_subregions']=[dict(s) for s in ASC_SUBREGIONS]
                else:record['controller_type_and_live_sid_qualified']=False
            else:record['reason']='short-source-layout-extent'
        else:record['reason']='missing-or-unresolved-register'
        bindings.append(record)

    def u32(raw):
        require(len(raw)==4,'phandle-or-cell-layout')
        return struct.unpack('<I',raw)[0]
    handles={}
    for path,props in nodes.items():
        if 'AAPL,phandle' in props:
            phandle=u32(props['AAPL,phandle']);require(phandle!=0,'zero-phandle')
            handles.setdefault(phandle,[]).append(path)
    interrupts=[]
    for path in sorted(nodes):
        props=nodes[path]
        if 'interrupts' not in props and 'interrupt-parent' not in props:continue
        record={'node':path,'route_allowed':False,'source_property':'interrupts','evidence_status':'unresolved'}
        if 'interrupt-parent' not in props or 'interrupts' not in props:
            record['reason']='missing-interrupt-reference-or-specifiers'
        else:
            phandle=u32(props['interrupt-parent']);targets=handles.get(phandle,[])
            record['parent_reference']={'phandle':phandle,'candidate_nodes':targets,
                                       'source_property':'interrupt-parent','byte_offset':0,'reference_scope':'selected-nodes-only'}
            if len(targets)!=1:record['reason']='missing-or-ambiguous-phandle'
            elif targets[0] not in ['/arm-io/aic','/arm-io/interrupt-controller']:
                record['reason']='unqualified-controller-node'
            else:
                target=targets[0];width_raw=nodes[target].get('#interrupt-cells')
                if width_raw is None:record['reason']='missing-controller-cell-width'
                else:
                    width=u32(width_raw);require(1<=width<=4,'unsupported-controller-cell-width')
                    raw=props['interrupts'];require(raw and len(raw)%(4*width)==0,'interrupt-specifier-layout')
                    record.update(evidence_status='unique-selected-reference-and-cell-boundaries',controller_node=target,
                        controller_compatible_qualified=False,controller_capacity_qualified=False,
                        source_cell_width=width,irq_roles_qualified=False,
                        specifiers=[{'byte_offset':offset,'controller_local_cells':list(struct.unpack('<'+'I'*width,raw[offset:offset+4*width]))}
                                    for offset in range(0,len(raw),4*width)])
        interrupts.append(record)
    gates=[]
    for path in [dcp,'/arm-io/dart-dcp','/arm-io/dart-dcp0','/arm-io/dart-disp0']:
        raw=nodes.get(path,{}).get('clock-gates')
        if raw is None:continue
        require(raw and len(raw)%4==0,'clock-gates-layout')
        gates.append({'node':path,'source':'src/pmgr.c::pmgr_adt_find_devices / src/pmgr.h',
            'property':'clock-gates','device_table_link_qualified':False,'power_operation_allowed':False,
            'entries':[{'byte_offset':i*4,'raw_id':v,'device_id':v&0xffff,'die_id':(v>>28)&15,
                        'uninterpreted_bits':v&0x0fff0000} for i,(v,) in enumerate(struct.iter_unpack('<I',raw))],
            'power_gates_bytes_equal':raw==nodes[path].get('power-gates'),
            'power_gates_semantics_qualified':False})
    manifest=Path(__file__).with_name('dcp-capsule-sources.json').read_bytes()
    return {'schema':1,'kind':'internal-dcp-evidence-capsule','input_sha256':input_sha256,
            'claimed_source_snapshot_sha256':source['claimed_source_snapshot_sha256'],
            'source_manifest_sha256':hashlib.sha256(manifest).hexdigest(),
            'authority':[],'ownership_open':False,'runtime_usable':False,'live_fdt_enriched':False,
            'source_bindings':bindings,'interrupt_dependencies':interrupts,'pmgr_dependencies':gates,
            'range_overlaps':expected['range_overlaps'],
            'unassigned_registers':[r for r in resources if (r['node'],r.get('reg_index')) not in assigned],
            'opaque_dependencies':expected['unresolved_dependencies'],
            'mapper_requirements':{'source':'src/dcp.c::dcp_init / src/dart.c::dart_init_adt',
                'dcp_sid_evidence':'ordered-first-child-reg-le32-missing',
                'display_sid_zero':'cold-source-policy-only-not-live-proof',
                'dart_compatible_vm_base_and_live_tables_qualified':False},
            'retained_backing_requirements':{'evidence_attached':False,'source':'src/kboot.c T8112 display mapping table',
                'carveout_roles':{'49':'asc-firmware','50':'dcp_data','57':'region57','94':'region94','95':'region95'},
                'also_required':['inherited-vram-framebuffer','iop-nub-segment-ranges','DCP-and-DISP-DART-tables',
                                 'transport-RTKit-AFK-buffers','outstanding-callback-and-swap-backing'],
                'release_policy':'retain-until-independent-device-specific-stop-proof'},
            'lifetime':{'scope':'one-caller-claimed-snapshot','session_receipt_attached':False,
                'invalidated_by':['reset','chainload','firmware-replacement','mapping-or-owner-transition'],
                'expiry_or_owner_loss':'retain-uncertain-backing-never-implicit-reclaim'},
            'next_gate':'Root-offline-filtered-controller-mapper-PMGR-and-backing-evidence; no new physical action'}


def main(argv=None):
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--input',type=Path,required=True);p.add_argument('--resources',type=Path,required=True)
    p.add_argument('--private-out',type=Path,required=True);a=p.parse_args(argv)
    try:
        from dcp_native_capture import bounded_file,private_file,private_json
        raw=bounded_file(a.input,65536);derived_raw=bounded_file(a.resources,2<<20)
        result=capsule(json.loads(raw,object_pairs_hook=unique_object),
                       json.loads(derived_raw,object_pairs_hook=unique_object),hashlib.sha256(raw).hexdigest())
        result['derived_file_sha256']=hashlib.sha256(derived_raw).hexdigest()
        a.private_out.mkdir(mode=0o700)
        with private_file(a.private_out/'input.json') as f:f.write(raw)
        with private_file(a.private_out/'resources.json') as f:f.write(derived_raw)
        private_json(a.private_out/'capsule.json',result)
        print(json.dumps({'schema':1,'capsule':'written','ownership_open':False,'runtime_usable':False}))
        return 0
    except Exception:
        print(json.dumps({'schema':1,'capsule':'rejected','ownership_open':False,'runtime_usable':False}))
        return 1


if __name__=='__main__':raise SystemExit(main())
