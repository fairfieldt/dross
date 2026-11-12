"""Synthetic filtered technical descriptors only. No target/snapshot access."""
import copy
import io
import json
from pathlib import Path
import struct
import tempfile
import unittest
from contextlib import redirect_stdout
import dcp_resources as m


def cells(*values):return struct.pack('<'+'I'*len(values),*values).hex()
def words(*values):return struct.pack('<'+'Q'*len(values),*values).hex()


def input_fixture():
    widths={'#address-cells':cells(2),'#size-cells':cells(2)}
    return {'schema':1,'kind':'dcp-resource-input','m1n1_revision':m.PIN,
        'board':{'model':'Mac14,2','target':'J413'},'root_address_space':'physical',
        'claimed_source_snapshot_sha256':'a'*64,'nodes':[
            {'path':'/','properties':widths.copy()},
            {'path':'/arm-io','properties':dict(widths,ranges=words(0x1000,0x200000000,0x10000))},
            {'path':'/arm-io/dcp','properties':{'reg':words(0x1800,0x100,0x2000,0x100),
                                             'interrupts':cells(42),'power-gates':cells(7)}}]}


class Resources(unittest.TestCase):
    def test_translation_and_provenance_never_grants_authority(self):
        source=input_fixture();original=copy.deepcopy(source);out=m.enrich(source)
        self.assertEqual(source,original)
        self.assertFalse(out['ownership_open']);self.assertFalse(out['runtime_usable']);self.assertFalse(out['live_fdt_enriched'])
        self.assertEqual([r['physical_address'] for r in out['register_descriptions']],[0x200000800,0x200001000])
        self.assertEqual(out['register_descriptions'][1]['provenance'],{'property':'reg','byte_offset':16,
            'translations':[{'node':'/arm-io','property':'ranges','byte_offset':0}]})
        self.assertTrue(all(not d['resolved'] for d in out['unresolved_dependencies']))

    def test_missing_or_unsupported_topology_is_unresolved(self):
        for key in ['ranges','#address-cells','#size-cells']:
            value=input_fixture();del value['nodes'][1]['properties'][key]
            out=m.enrich(value)
            self.assertTrue(all(r['status']=='unresolved' for r in out['register_descriptions']))
        value=input_fixture();value['nodes'][1]['properties']['ranges']=''
        self.assertEqual(m.enrich(value)['register_descriptions'][0]['reason'],'empty-ranges')
        value=input_fixture();value['nodes'][1]['properties']['#address-cells']=cells(3)
        self.assertEqual(m.enrich(value)['register_descriptions'][0]['reason'],'unsupported-or-missing-parent-cells')
        value=input_fixture();value['nodes'][1]['properties']['ranges']=words(0x3000,0x200000000,0x1000)
        self.assertEqual(m.enrich(value)['register_descriptions'][0]['reason'],'unmapped-register')
        value=input_fixture();value['nodes'][1]['properties']['ranges']=words(0x1000,0x200000000,0x850)
        self.assertEqual(m.enrich(value)['register_descriptions'][0]['reason'],'register-crosses-range')

    def test_ambiguous_overflow_malformed_or_private_extra_fields_rejected(self):
        for ranges in [words(0x1000,0x200000000,0x1000,0x1800,0x300000000,0x1000),
                       words(0x1000,(1<<64)-1,0x1000),words(0x1000,0x200000000,0), '00']:
            value=input_fixture();value['nodes'][1]['properties']['ranges']=ranges
            with self.assertRaises(m.Invalid):m.enrich(value)
        for key,value in [('schema',2),('m1n1_revision','unknown'),('root_address_space','unknown')]:
            source=input_fixture();source[key]=value
            with self.assertRaises(m.Invalid):m.enrich(source)
        source=input_fixture();source['nodes'][2]['properties']['serial-number']='00'
        with self.assertRaises(m.Invalid):m.enrich(source)
        source=input_fixture();source['nodes'].append(copy.deepcopy(source['nodes'][2]))
        with self.assertRaises(m.Invalid):m.enrich(source)
        with self.assertRaises(m.Invalid):json.loads('{"schema":1,"schema":1}',object_pairs_hook=m.unique_object)

    def test_private_cli_receipt_has_no_resource_values(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp=Path(tmp);source=tmp/'filtered.json';source.write_text(json.dumps(input_fixture()))
            stdout=io.StringIO()
            with redirect_stdout(stdout):code=m.main(['--input',str(source),'--private-out',str(tmp/'out')])
            self.assertEqual(code,0)
            self.assertEqual(json.loads(stdout.getvalue()),{'schema':1,'enrichment':'written','ownership_open':False,'runtime_usable':False})
            self.assertEqual((tmp/'out').stat().st_mode&0o777,0o700)
            self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in (tmp/'out').iterdir()))
            self.assertEqual((tmp/'out'/'input.json').read_bytes(),source.read_bytes())


if __name__=='__main__':unittest.main()
