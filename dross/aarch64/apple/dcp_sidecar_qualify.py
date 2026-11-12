#!/usr/bin/env python3
"""Offline historical DCP inventory qualifier; no device/proxy/snapshot access."""
import argparse
import hashlib
import json
from pathlib import Path
import struct

from dcp_capsule import capsule,canonical
from dcp_handoff import require,extent,BOOT_SIZES
from dcp_resources import unique_object,PIN


def raw_property(record):
    require(type(record) is dict and type(record.get('present')) is bool,'property-record')
    if not record['present']:
        require(set(record)=={'present'},'absent-property-record');return None
    require(set(record)=={'present','byte_offset','hex'} and type(record['byte_offset']) is int and
            record['byte_offset']==0 and type(record['hex']) is str and len(record['hex'])<=8192,'property-record')
    raw=bytes.fromhex(record['hex']);require(raw.hex()==record['hex'],'property-hex')
    return raw


def uint(v,limit=(1<<64)-1):
    require(type(v) is int and 0<=v<=limit,'unsigned-field');return v


def le32(raw):
    require(raw is not None and len(raw)==4,'u32-layout');return struct.unpack('<I',raw)[0]


def compatible(record,known):
    raw=raw_property(record)
    if raw is None or raw==b'':return None
    require(raw.endswith(b'\0'),'compatible-termination')
    values=raw.rstrip(b'\0').split(b'\0')
    require(all(v and all(32<=b<127 for b in v) for v in values),'compatible-layout')
    matches=[v.decode() for v in values if v.decode() in known]
    return matches[0] if len(matches)==1 else None


def first_child(record,parent):
    if record is None:return False
    require(type(record) is dict and type(record.get('path')) is str and
            record['path'].rsplit('/',1)[0]==parent and type(record.get('child_ordinal')) is int and
            record['child_ordinal']==0,'first-child-order')
    uint(record['global_node_ordinal'],32768)
    return True


def qualify(source,derived,sidecar,input_sha256):
    base=capsule(source,derived,input_sha256)
    require(type(sidecar) is dict and sidecar.get('schema') in [1,2] and type(sidecar['schema']) is int and
            sidecar.get('kind')=='dcp-offline-technical-sidecar' and sidecar.get('m1n1_revision')==PIN and
            sidecar.get('claimed_historical_snapshot_sha256')==source['claimed_source_snapshot_sha256'], 'sidecar-identity')
    require(sidecar.get('authority')==[],'sidecar-authority')
    require(sidecar.get('release_policy')=='retain-uncertain-backing-no-implicit-reclaim','sidecar-retention-policy')
    for field in ['ownership_open','runtime_usable','current_live_state','interrupt_index_roles_qualified','live_AIC_capacity_or_routing_qualified']:
        require(sidecar.get(field) is False,'sidecar-live-claim')
    nodes={n['path']:{k:bytes.fromhex(v) for k,v in n['properties'].items()} for n in source['nodes']}
    dcp=next(p for p in ['/arm-io/dcp','/arm-io/dcp0'] if p in nodes)
    regs={(r['node'],r.get('reg_index')):r for r in derived['register_descriptions'] if r['status']=='translated-description'}
    controllers={};irq=[]
    require(len(sidecar['controllers'])<=2,'controller-count')
    for c in sidecar['controllers']:
        path=c['path'];require(path in ['/arm-io/aic','/arm-io/interrupt-controller'] and path not in controllers,'controller-path')
        props=c['properties'];width=le32(raw_property(props['#interrupt-cells']));require(1<=width<=4,'irq-cell-width')
        if path in nodes and '#interrupt-cells' in nodes[path]:require(nodes[path]['#interrupt-cells']==raw_property(props['#interrupt-cells']),'controller-width-binding')
        profile=compatible(props['compatible'],{'aic,1','aic,2','aic,3'})
        offsets={}
        for name in ['aic-iack-offset','extint-baseaddress','cap0-offset','maxnumirq-offset']:
            raw=raw_property(props[name])
            if raw is not None:
                require(len(raw)==(8 if name=='aic-iack-offset' else 4),'aic-offset-layout')
                offsets[name]=int.from_bytes(raw,'little')
        r=regs.get((path,0));ack=offsets.get('aic-iack-offset')
        controllers[path]={'node':path,'historical_compatible_profile':profile,'declared_interrupt_cells':width,
            'source_offsets':offsets,'ack_offset_in_selected_reg':bool(r and ack is not None and ack%4==0 and ack+4<=r['bytes']),
            'capacity_qualified':False,'route_allowed':False}
    require(len(sidecar['interrupt_parent_global_lookup'])<=8,'reference-count')
    seen=set()
    for ref in sidecar['interrupt_parent_global_lookup']:
        path=ref['node'];require(path in nodes and path not in seen,'reference-node');seen.add(path)
        require(ref['property']=='interrupt-parent' and ref['byte_offset']==0 and
                bytes.fromhex(ref['raw_hex'])==nodes[path].get('interrupt-parent'),'parent-binding')
        raw=raw_property(ref['raw_interrupts']);require(raw==nodes[path].get('interrupts'),'interrupt-binding')
        count=uint(ref['global_match_count'],32768);matches=ref['matches'];require(len(matches)==count,'global-match-count')
        require(len({m['path'] for m in matches})==count,'global-match-duplicates')
        for match in matches:uint(match['global_node_ordinal'],32768)
        target=matches[0]['path'] if count==1 else None
        record={'node':path,'global_match_count':count,'target':target,'candidate_locations':matches,
                'historical_reference_qualified':bool(target in controllers), 'irq_roles_qualified':False,'route_allowed':False}
        if target in controllers:
            require(nodes.get(target,{}).get('AAPL,phandle')==bytes.fromhex(ref['raw_hex']),'global-target-binding')
            width=controllers[target]['declared_interrupt_cells'];require(raw and len(raw)%(4*width)==0,'interrupt-layout')
            record['specifier_count']=len(raw)//(4*width)
        irq.append(record)
    seen_references=set(seen)
    mappers=[];seen=set()
    require(len(sidecar['mappers'])<=3,'mapper-count')
    for item in sidecar['mappers']:
        path=item['path'];require(path in nodes and path in ['/arm-io/dart-dcp','/arm-io/dart-dcp0','/arm-io/dart-disp0'] and path not in seen,'mapper-path');seen.add(path)
        props=item['properties'];profile=compatible(props['compatible'],{'dart,t8020','dart,t6000','dart,t8110'})
        child=item['first_child'];has_child=first_child(child,path)
        require(uint(item['ordered_child_count'],32768)>0 if has_child else item['ordered_child_count']==0,'mapper-child-count')
        sid=le32(raw_property(child['raw_reg_or_sid'])) if has_child else None
        if sid is not None and profile:require(sid<(256 if profile=='dart,t8110' else 32),'mapper-sid-range')
        vm=raw_property(props['vm-base']);require(vm is None or len(vm) in [4,8],'vm-base-layout')
        mappers.append({'node':path,'historical_compatible_profile':profile,'historical_first_child_sid':sid,
            'first_child_provenance':child,'historical_sid_record_qualified':bool(profile and sid is not None),
            'raw_vm_base':int.from_bytes(vm,'little') if vm is not None else None,
            'effective_vm_base_qualified':False,'live_sid_or_tables_qualified':False})
    power=qualify_pmgr(sidecar['pmgr'],base,regs)
    backing=sidecar['backing'];require(backing['live_custody_qualified'] is False and
        backing['DCP_DISP_piodma_live_mappings_qualified'] is False and backing['active_firmware_callback_actor'] is None,'backing-live-claim')
    child=sidecar['asc_ordered_first_child'];segments=[]
    if first_child(child,dcp):
        raw=raw_property(child['segment_ranges'])
        if raw is not None:
            require(len(raw)%32==0 and len(raw)//32<=128,'segment-layout')
            for p,i,r,n,u in struct.iter_unpack('<QQQII',raw):
                extent(p,n);segments.append({'physical':p,'iova':i,'remap':r,'bytes':n,'unknown':u})
            require(canonical(segments)==canonical(backing['segments']),'segment-binding')
    ids=set()
    for c in backing['carveouts']:
        require(c['region_id'] in [49,50,57,94,95] and c['region_id'] not in ids,'carveout-id')
        ids.add(c['region_id']);extent(c['physical'],c['bytes'])
    locations=backing['carveout_property_locations'];require(len(locations)==len(ids) and {x['region_id'] for x in locations}==ids,'carveout-location-set')
    for x in locations:require(x['node']=='/chosen/carveout-memory-map' and x['property']=='region-id-'+str(x['region_id']) and x['byte_offset']==0,'carveout-provenance')
    bounds=qualify_bounds(sidecar['schema'],backing)
    blockers=['AIC-capacity-and-interrupt-index-roles','effective-DART-mappings-and-table-custody',
              'current-callback-actor-and-session-handoff','inherited-backing-aliases-and-custody']
    if sidecar['schema']==1:blockers.insert(0,'missing-backing-RAM-envelope-and-raw-carveout-binding')
    return {'schema':1,'kind':'dcp-historical-inventory-qualification','base_capsule':base,
        'source_manifest_sha256':hashlib.sha256(Path(__file__).with_name('dcp-sidecar-sources.json').read_bytes()).hexdigest(),
        'authority':[],'ownership_open':False,'runtime_usable':False,'live_fdt_enriched':False,
        'current_live_state':False,'missing_global_reference_nodes':sorted({r['node'] for r in base['interrupt_dependencies']}-seen_references),'controllers':list(controllers.values()),'interrupt_references':irq,
        'mapper_records':mappers,'pmgr':power,'backing':{'retained_sidecar_facts':backing,'segment_raw_binding_checked':bool(segments),
            'all_five_carveout_roles_present':ids=={49,50,57,94,95},**bounds,'live_custody_qualified':False},
        'session_reference':sidecar['session_reference'],'session_reference_opened_or_attested':False,
        'sidecar_schema':sidecar['schema'],'blockers':blockers,
        'release_policy':'retain-uncertain-backing-no-implicit-reclaim'}


# This verifies the producer profile; it is never substituted for reported RAM.
V2_COLLECTOR_ALLOWLIST = [[0x800000000,0xe00000000]]
V2_RAM_DERIVATION = 'base=physical_base&~0xffffffff; bytes=actual_memory_size or memory_size+physical_base-base'


def qualify_bounds(schema,backing):
    closed={'ram_envelope_present':False,'independent_ram_bounds_qualified':False,
            'carveout_raw_property_bytes_present':False}
    if schema==1:return closed
    witness=backing.get('bootargs_ram_source')
    require(type(witness) is dict and set(witness)=={'revision','file_bytes','file_sha256','fields','derivation','collector_allowlist'},'v2-bootargs-provenance')
    rev=witness['revision'];require(type(rev) is int and rev in BOOT_SIZES,'v2-bootargs-revision')
    size=witness['file_bytes'];require(type(size) is int and size==BOOT_SIZES[rev],'v2-bootargs-file-size')
    digest=witness['file_sha256'];require(type(digest) is str and len(digest)==64 and all(c in '0123456789abcdef' for c in digest),'v2-bootargs-file-hash')
    require(witness['derivation']==V2_RAM_DERIVATION,'v2-ram-derivation')
    require(canonical(witness['collector_allowlist'])==canonical(V2_COLLECTOR_ALLOWLIST),'v2-collector-profile')
    fields=witness['fields'];offsets={'physical_base':16,'memory_size':24,'actual_memory_size':size-8}
    require(type(fields) is dict and set(fields)==set(offsets),'v2-bootargs-fields')
    values={}
    for name,offset in offsets.items():
        field=fields[name]
        require(type(field) is dict and set(field)=={'byte_offset','hex'} and type(field['byte_offset']) is int and field['byte_offset']==offset,'v2-field-location')
        text=field['hex'];require(type(text) is str and len(text)==16,'v2-field-layout')
        raw=bytes.fromhex(text);require(raw.hex()==text and len(raw)==8,'v2-field-layout')
        values[name]=int.from_bytes(raw,'little')
    physical,memory,actual=(values[k] for k in offsets)
    base=physical&~0xffffffff;length=actual or memory+physical-base
    lo,hi=extent(base,length)
    require(any(start<=lo and hi<=end for start,end in witness['collector_allowlist']),'v2-ram-outside-collector')
    mapped_lo,mapped_hi=extent(physical,memory)
    require(lo<=mapped_lo and mapped_hi<=hi,'v2-boot-mapping-outside-ram')
    require(canonical(backing.get('bootargs_ram_envelope'))==canonical([base,length]),'v2-ram-envelope-mismatch')
    def bounded(address,n):
        start,end=extent(address,n);require(lo<=start and end<=hi,'v2-backing-outside-ram')
    carveouts={c['region_id']:c for c in backing['carveouts']}
    require(set(carveouts)=={49,50,57,94,95} and len(backing['carveouts'])==5,'v2-carveout-roles')
    records=backing.get('raw_carveout_properties');require(type(records) is list and len(records)==5,'v2-raw-carveout-provenance')
    seen=set()
    for record in records:
        require(type(record) is dict and set(record)=={'region_id','node','property','byte_offset','raw16_hex'},'v2-carveout-record')
        ident=record['region_id'];require(type(ident) is int and ident in carveouts and ident not in seen,'v2-carveout-identity');seen.add(ident)
        require(record['node']=='/chosen/carveout-memory-map' and record['property']=='region-id-'+str(ident) and type(record['byte_offset']) is int and record['byte_offset']==0,'v2-carveout-location')
        text=record['raw16_hex'];require(type(text) is str and len(text)==32,'v2-carveout-layout')
        raw=bytes.fromhex(text);require(raw.hex()==text and len(raw)==16,'v2-carveout-layout')
        address,n=struct.unpack('<QQ',raw);c=carveouts[ident]
        require(canonical([address,n])==canonical([c['physical'],c['bytes']]),'v2-carveout-raw-binding')
        bounded(address,n)
    for segment in backing['segments']:bounded(segment['physical'],segment['bytes'])
    # Ignore the producer's bounded flag as proof; recompute its reported span.
    fb=backing['bootargs_framebuffer'];require(type(fb) is dict,'v2-framebuffer-record')
    fb_base=uint(fb['base']);stride=uint(fb['stride']);height=uint(fb['height'])
    fb_bounded=False
    if stride and height:
        require(stride*height<(1<<64),'v2-framebuffer-overflow');bounded(fb_base,stride*height);fb_bounded=True
    vram=raw_property(backing['vram_reg']);vram_bounded=False
    if vram is not None:
        require(len(vram)==16,'v2-vram-layout');address,n=struct.unpack('<QQ',vram);bounded(address,n);vram_bounded=True
    return {'ram_envelope_present':True,'independent_ram_bounds_qualified':True,
        'carveout_raw_property_bytes_present':True,'derived_ram_envelope':[base,length],
        'bootargs_field_provenance':witness,'bootargs_file_identity_independently_rehashed':False,
        'qualification_scope':'historical-field-witness-and-span-membership-only',
        'checked_carveout_count':len(carveouts),'checked_segment_count':len(backing['segments']),
        'reported_framebuffer_span_bounded':fb_bounded,'reported_vram_span_bounded':vram_bounded,
        'exclusive_allocation_or_custody_qualified':False}


def qualify_pmgr(p,base,regs):
    require(p['node']=='/arm-io/pmgr' and p['source_profile']=='cf37927d-pmgr.c-packed48' and
            p['cycles_and_live_power_qualified'] is False and p['power_operation_allowed'] is False,'pmgr-profile')
    requests=p['clock_gate_requests'];require(len(requests)<=64,'gate-count')
    known={(d['node'],e['byte_offset']):e for d in base['pmgr_dependencies'] for e in d['entries']}
    seen=set()
    for g in requests:
        key=(g['node'],g['byte_offset']);require(key not in seen,'duplicate-gate');seen.add(key)
        v=uint(g['raw_id'],0xffffffff)
        require((g['device_id'],g['die_id'],g['uninterpreted_bits'])==(v&65535,v>>28,v&0x0fff0000),'gate-layout')
        if key in known:require(canonical(g)==canonical(dict(node=g['node'],**known[key])),'gate-binding')
    require(set(known)<=seen,'missing-selected-gates')
    evidence=p['first_two_id1_evidence'];complete=p['id_selection_evidence_complete']
    require(type(complete) is bool,'id-selection-type')
    if not complete:return {'id_parent_closure_qualified':False,'reason':'missing-id-selection','power_operation_allowed':False}
    require(len(evidence)==2 and uint(p['device_record_count'])>=2,'id-selection')
    first=[]
    for i,e in enumerate(evidence):
        require(e['record_ordinal']==i and e['byte_offset']==i*48+3 and len(bytes.fromhex(e['raw_hex']))==1,'id-selection-location')
        first.append(bytes.fromhex(e['raw_hex'])[0])
    width=8 if first[0]!=first[1] else 16;require(p['selected_id_width']==width,'id-selection-width')
    require(type(p['ps_regs_present_and_nonempty']) is bool and type(p['ps_groups_present_and_nonempty']) is bool,'ps-selection-type')
    use_groups=not p['ps_regs_present_and_nonempty'];key='ps-groups' if use_groups else 'ps-regs'
    require(p['selected_ps_property']==key,'ps-selection')
    rows={};byid={}
    require(len(p['records'])<=512 and len(p['ps_rows'])<=256,'pmgr-count')
    for r in p['records']:
        raw=bytes.fromhex(r['raw48_hex']);ordinal=uint(r['record_ordinal']);require(len(raw)==48 and ordinal<p['device_record_count'] and r['byte_offset']==ordinal*48 and ordinal not in rows,'pmgr-record-location')
        ident=raw[3] if width==8 else struct.unpack_from('<H',raw,26)[0]
        parents=list(raw[4:6]) if width==8 else list(struct.unpack_from('<HH',raw,4))
        index=raw[19] if use_groups else raw[11]
        require(canonical([r['device_id'],r['parent_ids'],r['ps_index']])==canonical([ident,parents,index]),'pmgr-record-decode')
        if ordinal<2:require(raw[3]==first[ordinal],'pmgr-selection-binding')
        item={'record_ordinal':ordinal,'device_id':ident,'parents':parents,'virtual':bool(raw[0]&0x10),
              'ps_index':index,'source_offset':(int.from_bytes(raw[16:20],'little')&0xffffff) if use_groups else raw[10]*8}
        rows[ordinal]=item;byid.setdefault(ident,[]).append(item)
    ps={}
    for r in p['ps_rows']:
        i=uint(r['row_ordinal'],255);require(r['byte_offset']==i*12 and i not in ps,'ps-row-location')
        raw=bytes.fromhex(r['raw12_hex']);require(type(r['present']) is bool and len(raw)==(12 if r['present'] else 0),'ps-row-layout')
        ps[i]=struct.unpack('<III',raw) if r['present'] else None
    ambiguous=[i for i,v in byid.items() if len(v)!=1]
    missing=sorted({i for values in byid.values() for r in values for i in r['parents'] if i and i not in byid} |
                   {g['device_id'] for g in requests if g['device_id'] not in byid})
    graph={i:{n for n in v[0]['parents'] if n in byid and n} for i,v in byid.items() if len(v)==1}
    remaining=set(graph);progress=True
    while progress:
        leaves={i for i in remaining if not (graph[i]&remaining)};progress=bool(leaves);remaining-=leaves
    recipes=[]
    for g in requests:
        pending=[g['device_id']];visited=set()
        while pending:
            ident=pending.pop()
            if ident in visited:continue
            visited.add(ident);values=byid.get(ident,[])
            if len(values)!=1:continue
            r=values[0];pending.extend(i for i in r['parents'] if i)
            row=ps.get(r['ps_index']);status='unresolved-ps-link'
            if r['virtual']:status='virtual-no-power-register-operation'
            elif row and g['die_id']==0:
                resource=regs.get(('/arm-io/pmgr',row[0]));offset=row[1]+r['source_offset']
                if resource and offset%4==0 and offset+4<=resource['bytes']:
                    status='historical-source-recipe-in-selected-reg'
            require(len(recipes)<1024,'pmgr-recipe-bound')
            recipes.append({'request_gate':g,'record':r,'ps_property':key,'ps_row':list(row) if row else None,
                            'recipe_status':status,'power_operation_allowed':False})
    reported=p['unresolved_device_matches'];require(type(reported) is list and len(reported)<=512,'reported-pmgr-matches')
    return {'selected_id_width':width,'selected_ps_property':key,'id_parent_closure_qualified':not (ambiguous or missing or remaining or reported),
            'filter_reported_unresolved_matches':reported,
            'ambiguous_device_ids':ambiguous,'missing_parent_or_gate_ids':missing,'cycle_blocked_device_ids':sorted(remaining),
            'source_records':list(rows.values()),'source_recipes':recipes,'power_operation_allowed':False,
            'global_device_id_uniqueness_proved':False}


def main(argv=None):
    p=argparse.ArgumentParser(description=__doc__)
    for name in ['input','resources','sidecar','private-out']:p.add_argument('--'+name,type=Path,required=True)
    a=p.parse_args(argv)
    try:
        from dcp_native_capture import bounded_file,private_file,private_json
        raw=bounded_file(a.input,65536);derived=bounded_file(a.resources,2<<20);sidecar=bounded_file(a.sidecar,65536)
        result=qualify(json.loads(raw,object_pairs_hook=unique_object),json.loads(derived,object_pairs_hook=unique_object),
                       json.loads(sidecar,object_pairs_hook=unique_object),hashlib.sha256(raw).hexdigest())
        result['sidecar_sha256']=hashlib.sha256(sidecar).hexdigest()
        a.private_out.mkdir(mode=0o700)
        for name,data in [('input.json',raw),('resources.json',derived),('sidecar.json',sidecar)]:
            with private_file(a.private_out/name) as f:f.write(data)
        private_json(a.private_out/'qualification.json',result)
        print(json.dumps({'qualification':'historical-only','ownership_open':False,'runtime_usable':False}))
        return 0
    except Exception:
        print(json.dumps({'qualification':'rejected','ownership_open':False,'runtime_usable':False}));return 1


if __name__=='__main__':raise SystemExit(main())
