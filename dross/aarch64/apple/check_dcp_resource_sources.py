#!/usr/bin/env python3
"""Compare synthetic two-cell ADT register translation with pinned m1n1 get_reg."""
import argparse
import hashlib
import json
from pathlib import Path
import sys
sys.dont_write_bytecode=True
from test_dcp_resources import m,input_fixture
from test_dcp_handoff import adt_node


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--m1n1',type=Path,required=True);args=p.parse_args()
    pins=json.loads(Path(__file__).with_name('dcp-handoff-sources.json').read_text())
    path=args.m1n1/'proxyclient/m1n1/adt.py'
    assert hashlib.sha256(path.read_bytes()).hexdigest()==pins['m1n1']['proxyclient/m1n1/adt.py']
    sys.path.insert(0,str(args.m1n1/'proxyclient'))
    from m1n1.adt import ADTNode,ADTNodeStruct
    data=input_fixture();nodes={n['path']:n['properties'] for n in data['nodes']}
    def node(path):
        children=[node(n) for n in nodes if n!='/' and m.parent(n)==path]
        name='device-tree' if path=='/' else path.rsplit('/',1)[1]
        return adt_node(name,[(k,bytes.fromhex(v)) for k,v in nodes[path].items()],children)
    tree=ADTNode(ADTNodeStruct.parse(node('/')))
    actual=tree['/arm-io/dcp']
    resources=m.enrich(data)['register_descriptions']
    for i,resource in enumerate(resources):
        assert actual.get_reg(i)==(resource['physical_address'],resource['bytes'])
    assert 'm1n1.setup' not in sys.modules and 'm1n1.proxyutils' not in sys.modules
    print('Synthetic two-cell register/ranges translation agrees with hash-pinned m1n1 get_reg; authority remains closed.')


if __name__=='__main__':main()
