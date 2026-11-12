#!/usr/bin/env python3
"""Compare synthetic two-cell ADT register translation with pinned m1n1 get_reg."""
import argparse
import hashlib
import json
from pathlib import Path
import sys
sys.dont_write_bytecode=True
from test_dcp_resources import m,input_fixture,native_shape_fixture
from test_dcp_handoff import adt_node


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--m1n1',type=Path,required=True);args=p.parse_args()
    pins=json.loads(Path(__file__).with_name('dcp-handoff-sources.json').read_text())
    path=args.m1n1/'proxyclient/m1n1/adt.py'
    assert hashlib.sha256(path.read_bytes()).hexdigest()==pins['m1n1']['proxyclient/m1n1/adt.py']
    sys.path.insert(0,str(args.m1n1/'proxyclient'))
    from m1n1.adt import ADTNode,ADTNodeStruct
    def source_tree(data):
        nodes={n['path']:n['properties'] for n in data['nodes']}
        def node(path):
            children=[node(n) for n in nodes if n!='/' and m.parent(n)==path]
            name='device-tree' if path=='/' else path.rsplit('/',1)[1]
            return adt_node(name,[(k,bytes.fromhex(v)) for k,v in nodes[path].items()],children)
        return ADTNode(ADTNodeStruct.parse(node('/')))
    count=0
    for data in [input_fixture(),native_shape_fixture()]:
        tree=source_tree(data)
        for resource in m.enrich(data)['register_descriptions']:
            assert resource['status']=='translated-description'
            actual=tree[resource['node']].get_reg(resource['reg_index'])
            assert actual==(resource['physical_address'],resource['bytes'])
            count+=1
    # Source get_reg selects the first point match. Do not qualify that choice
    # when multiple captured ranges intersect the whole register extent.
    from test_dcp_resources import words
    data=input_fixture();data['nodes'][1]['properties']['ranges']+=words(0x1800,0x300000000,0x100)
    for reverse in [False,True]:
        if reverse:
            raw=bytes.fromhex(data['nodes'][1]['properties']['ranges'])
            data['nodes'][1]['properties']['ranges']=(raw[24:]+raw[:24]).hex()
        first=source_tree(data)['/arm-io/dcp'].get_reg(0)
        assert first[0] in [0x200000800,0x300000000]
        resource=m.enrich(data)['register_descriptions'][0]
        assert resource['status']=='unresolved' and resource['physical_address'] is None
        assert resource['reason']=='ambiguous-register-ranges'
    assert 'm1n1.setup' not in sys.modules and 'm1n1.proxyutils' not in sys.modules
    print(f'{count} synthetic/native-shaped register translations agree with pinned get_reg; conflicting first-match choices remain unresolved; authority closed.')


if __name__=='__main__':main()
