#!/usr/bin/env python3
"""Offline, private DCP register-description enrichment from filtered ADT bytes.

No snapshot/device/proxy imports or access. Translation describes evidence;
no resource capability, mapping, firmware action or live FDT is produced.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct

from dcp_handoff import Invalid, require, extent

MAX_PROPERTY_BYTES = 4096
MAX_REG_ENTRIES = MAX_PROPERTY_BYTES // 16

PIN = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
PATHS = {'/','/arm-io','/arm-io/dcp','/arm-io/dcp0','/arm-io/dart-dcp',
         '/arm-io/dart-dcp0','/arm-io/dart-disp0','/arm-io/aic',
         '/arm-io/interrupt-controller','/arm-io/pmgr'}
PROPERTIES = {'#address-cells','#size-cells','ranges','reg','AAPL,phandle',
              '#interrupt-cells','interrupt-parent','interrupts',
              'clock-gates','clock-ids','power-gates'}


def unique_object(pairs):
    out = {}
    for key,value in pairs:
        require(key not in out,'duplicate-json-key')
        out[key] = value
    return out


def parent(path):
    return path.rsplit('/',1)[0] or '/'


def enrich(data):
    require(type(data) is dict and set(data) == {'schema','kind','m1n1_revision','board',
            'claimed_source_snapshot_sha256','root_address_space','nodes'}, 'input-schema')
    require(type(data['schema']) is int and data['schema'] == 1 and
            data['kind'] == 'dcp-resource-input' and data['m1n1_revision'] == PIN, 'input-version')
    require(data['board'] == {'model':'Mac14,2','target':'J413'} and
            data['root_address_space'] == 'physical', 'input-board-or-root-space')
    digest = data['claimed_source_snapshot_sha256']
    require(type(digest) is str and re.fullmatch('[0-9a-f]{64}',digest) is not None,'input-provenance')
    require(type(data['nodes']) is list and 0 < len(data['nodes']) <= len(PATHS),'node-count')
    nodes = {}
    for item in data['nodes']:
        require(type(item) is dict and set(item) == {'path','properties'},'node-schema')
        path,props = item['path'],item['properties']
        require(type(path) is str and path in PATHS and path not in nodes,'node-path')
        require(type(props) is dict and set(props) <= PROPERTIES,'property-selection')
        decoded = {}
        for key,value in props.items():
            require(type(value) is str and len(value) <= 2 * MAX_PROPERTY_BYTES and len(value)%2 == 0 and
                    re.fullmatch('[0-9a-f]*',value) is not None,'property-hex')
            decoded[key] = bytes.fromhex(value)
        nodes[path] = decoded
    require(sum(p in nodes for p in ['/arm-io/dcp','/arm-io/dcp0']) == 1,'internal-dcp-selection')

    def cells(path):
        props = nodes.get(path,{})
        pair = []
        for key in ['#address-cells','#size-cells']:
            raw = props.get(key)
            if raw is None:return None
            require(len(raw) == 4,'cell-width-layout')
            pair.append(struct.unpack('<I',raw)[0])
        return tuple(pair)

    range_cache,overlap_audit = {},[]
    def bus_ranges(bus,raw):
        if bus in range_cache:return range_cache[bus]
        require(len(raw)%24 == 0 and len(raw)//24 <= 64,'ranges-layout')
        ranges = list(struct.iter_unpack('<QQQ',raw))
        for child,physical,n in ranges:
            extent(child,n);extent(physical,n)
        # Audit every overlap once, without using it to select a register's
        # mapping. Preserve original property order and byte offsets.
        pairs = [{'byte_offsets':[i*24,j*24]} for i,(a,b,n) in enumerate(ranges)
                 for j,(c,d,m) in enumerate(ranges) if i<j and a<c+m and c<a+n]
        if pairs:overlap_audit.append({'node':bus,'property':'ranges','overlap_pairs':pairs})
        range_cache[bus] = ranges
        return ranges

    def translate(bus,address,size):
        trace = []
        while bus != '/':
            if bus not in nodes:return None,trace,'missing-ancestor'
            up = parent(bus)
            if cells(bus) != (2,2) or cells(up) != (2,2):
                return None,trace,'unsupported-or-missing-cells'
            raw = nodes[bus].get('ranges')
            if raw is None:return None,trace,'missing-ranges'
            if not raw:return None,trace,'empty-ranges'
            ranges = bus_ranges(bus,raw)
            end = extent(address,size)[1]
            touching = [(i,a,b,n) for i,(a,b,n) in enumerate(ranges)
                        if address<a+n and a<end]
            covering = [i for i,a,b,n in touching if a<=address and end<=a+n]
            if len(touching) != 1 or not covering:
                trace.append({'node':bus,'property':'ranges',
                              'intersecting_byte_offsets':[i*24 for i,a,b,n in touching],
                              'fully_covering_byte_offsets':[i*24 for i in covering]})
                reason = ('unmapped-register' if not touching else
                          'ambiguous-register-ranges' if len(touching)>1 else 'register-crosses-range')
                return None,trace,reason
            index,child,physical,n = touching[0]
            address = address-child+physical
            extent(address,size)
            trace.append({'node':bus,'property':'ranges','byte_offset':index*24})
            bus = up
        if cells('/') != (2,2):return None,trace,'unsupported-or-missing-root-cells'
        return address,trace,None

    resources,dependencies = [],[]
    for path,props in sorted(nodes.items()):
        if 'reg' in props:
            bus = parent(path)
            if path == '/' or cells(bus) != (2,2):
                resources.append({'node':path,'property':'reg','status':'unresolved',
                                  'reason':'unsupported-or-missing-parent-cells'})
            else:
                raw = props['reg']
                require(raw and len(raw)%16 == 0 and len(raw)//16 <= MAX_REG_ENTRIES,'reg-layout')
                for i,(address,size) in enumerate(struct.iter_unpack('<QQ',raw)):
                    extent(address,size)
                    physical,trace,reason = translate(bus,address,size)
                    resource = {'node':path,'reg_index':i,'bus_address':address,'bytes':size,
                                'physical_address':physical,'status':'unresolved' if reason else 'translated-description',
                                'provenance':{'property':'reg','byte_offset':i*16,'translations':trace}}
                    if reason:resource['reason'] = reason
                    resources.append(resource)
        for key in sorted(set(props)-{'reg','ranges','#address-cells','#size-cells'}):
            dependencies.append({'node':path,'property':key,'encoding':'adt-raw-hex',
                                 'value':props[key].hex(),'resolved':False})
    return {'schema':1,'kind':'dcp-resource-enrichment','m1n1_revision':PIN,
            'claimed_source_snapshot_sha256':digest,'root_address_space':'caller-asserted-physical',
            'ownership_open':False,'runtime_usable':False,'live_fdt_enriched':False,
            'register_descriptions':resources,'range_overlaps':overlap_audit,
            'unresolved_dependencies':dependencies,
            'remaining_requirements':['qualified-resource-roles','controller-specific-interrupts',
                'mapper-and-memory-custody','firmware-and-session-handoff']}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input',type=Path,required=True,help='Root filtered technical JSON, never raw ADT')
    parser.add_argument('--private-out',type=Path,required=True,help='new private directory below trusted parent')
    args = parser.parse_args(argv)
    try:
        require(args.input.is_file(),'input-file')
        with args.input.open('rb') as file:raw = file.read(65537)
        require(len(raw) <= 65536,'input-size')
        result = enrich(json.loads(raw,object_pairs_hook=unique_object))
        result['input_sha256'] = hashlib.sha256(raw).hexdigest()
        # Reuse the capture tool's exclusive 0600 file helper, never its transport.
        from dcp_native_capture import private_file, private_json
        args.private_out.mkdir(mode=0o700)
        with private_file(args.private_out/'input.json') as file:file.write(raw)
        private_json(args.private_out/'resources.json',result)
        print(json.dumps({'schema':1,'enrichment':'written','ownership_open':False,'runtime_usable':False}))
        return 0
    except Exception:
        print(json.dumps({'schema':1,'enrichment':'rejected','ownership_open':False,'runtime_usable':False}))
        return 1


if __name__=='__main__':raise SystemExit(main())
