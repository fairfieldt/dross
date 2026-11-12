"""Source-shaped synthetic sidecars only; no target or private input reads."""
import copy
import hashlib
import io
import json
from pathlib import Path
import struct
import tempfile
import unittest
from contextlib import redirect_stdout

import dcp_sidecar_qualify as m
import dcp_sidecar
from dcp_handoff import Invalid
from test_dcp_capsule import inputs,bound
from test_dcp_resources import cells
from test_dcp_sidecar import fixture as filter_fixture,row


def legacy_filtered(nodes,description,*args):
    # Emulate the preserved v1 artifact with the current producer; never infer
    # bounds from new fields merely being present in a schema1 document.
    nodes=copy.deepcopy(nodes)
    for c in description['carveouts']:
        nodes.setdefault('/chosen/carveout-memory-map',{})['region-id-'+str(c['region_id'])]=struct.pack('<QQ',c['physical'],c['bytes'])
    result=dcp_sidecar.filtered(nodes,description,*args)
    result['schema']=1
    for name in ['bootargs_ram_envelope','bootargs_ram_source','raw_carveout_properties']:
        result['backing'].pop(name)
    return result


def case():
    source=inputs();props={n['path']:n['properties'] for n in source['nodes']}
    props['/arm-io/dcp']['clock-gates']=cells(303)
    props['/arm-io/dcp']['power-gates']=cells(303)
    props['/arm-io/dcp']['interrupt-parent']=cells(17)
    props['/arm-io/dcp']['interrupts']=cells(12,13)
    props['/arm-io/aic']['AAPL,phandle']=cells(17)
    derived,digest=bound(source)
    nodes,description=filter_fixture()
    nodes['/arm-io/aic']['aic-iack-offset']=struct.pack('<Q',16)
    segment={'physical':0x800100000,'iova':0x10000,'remap':0x20000,'bytes':0x4000,'unknown':0}
    nodes['/arm-io/dcp/iop-dcp-nub']['segment-ranges']=struct.pack('<QQQII',*segment.values())
    description['segments']=[segment]
    description['carveouts']=[{'region_id':n,'physical':0x800200000+i*0x4000,'bytes':0x4000} for i,n in enumerate([49,50,57,94,95])]
    sidecar=legacy_filtered(nodes,description,'a'*64)
    return source,derived,sidecar,digest


class Qualifier(unittest.TestCase):
    def test_historical_qualification_preserves_inputs_and_closed_states(self):
        source,derived,s,digest=case();saved=copy.deepcopy((source,derived,s))
        out=m.qualify(source,derived,s,digest)
        self.assertEqual((source,derived,s),saved)
        self.assertEqual(out['controllers'][0]['historical_compatible_profile'],'aic,2')
        self.assertTrue(out['controllers'][0]['ack_offset_in_selected_reg'])
        self.assertFalse(out['controllers'][0]['capacity_qualified'])
        self.assertTrue(out['interrupt_references'][0]['historical_reference_qualified'])
        self.assertTrue(out['mapper_records'][0]['historical_sid_record_qualified'])
        self.assertFalse(out['mapper_records'][0]['live_sid_or_tables_qualified'])
        self.assertTrue(out['pmgr']['id_parent_closure_qualified'])
        self.assertEqual(len(out['pmgr']['source_recipes']),3)
        self.assertTrue(out['backing']['segment_raw_binding_checked'])
        self.assertTrue(out['backing']['all_five_carveout_roles_present'])
        self.assertFalse(out['backing']['independent_ram_bounds_qualified'])
        for field in ['ownership_open','runtime_usable','live_fdt_enriched','current_live_state']:self.assertFalse(out[field])
        self.assertEqual(out['authority'],[])

    def test_snapshot_and_reference_tampering_or_escalation_rejected(self):
        source,derived,s,digest=case()
        changes=[lambda x:x.update(claimed_historical_snapshot_sha256='b'*64),
                 lambda x:x.update(ownership_open=True),lambda x:x.update(authority=['MMIO']),
                 lambda x:x.update(release_policy='free-on-owner-loss'),
                 lambda x:x['interrupt_parent_global_lookup'][0].update(raw_hex='01000000'),
                 lambda x:x['interrupt_parent_global_lookup'][0].update(global_match_count=2),
                 lambda x:x['backing']['segments'][0].update(iova=99),
                 lambda x:x['pmgr']['records'][0].update(byte_offset=1)]
        for change in changes:
            bad=copy.deepcopy(s);change(bad)
            with self.assertRaises(Invalid):m.qualify(source,derived,bad,digest)

    def test_unknown_compatible_duplicate_reference_and_bad_sid(self):
        source,derived,s,digest=case()
        s['controllers'][0]['properties']['compatible']['hex']=b'unknown\0'.hex()
        s['mappers'][0]['properties']['compatible']['hex']=b'unknown\0'.hex()
        s['interrupt_parent_global_lookup'][0]['global_match_count']=2
        s['interrupt_parent_global_lookup'][0]['matches'].append({'path':'/another-controller','global_node_ordinal':99})
        out=m.qualify(source,derived,s,digest)
        self.assertIsNone(out['controllers'][0]['historical_compatible_profile'])
        self.assertFalse(out['interrupt_references'][0]['historical_reference_qualified'])
        self.assertFalse(out['mapper_records'][0]['historical_sid_record_qualified'])
        source,derived,s,digest=case();s['mappers'][0]['first_child']['raw_reg_or_sid']['hex']=struct.pack('<I',256).hex()
        with self.assertRaises(Invalid):m.qualify(source,derived,s,digest)
        source,derived,s,digest=case();s['mappers'][0]['first_child']['child_ordinal']=1
        with self.assertRaises(Invalid):m.qualify(source,derived,s,digest)

    def test_pmgr_cycles_missing_ps_virtual_and_group_layout(self):
        source,derived,s,digest=case()
        # Replace the selected closure's first record with a cycle to the gate.
        record=s['pmgr']['records'][0];raw=bytearray.fromhex(record['raw48_hex']);struct.pack_into('<HH',raw,4,303,0)
        record.update(raw48_hex=raw.hex(),parent_ids=[303,0])
        out=m.qualify(source,derived,s,digest)
        self.assertFalse(out['pmgr']['id_parent_closure_qualified'])
        self.assertTrue(out['pmgr']['cycle_blocked_device_ids'])
        source,derived,s,digest=case();s['pmgr']['ps_rows'][2].update(present=False,raw12_hex='')
        out=m.qualify(source,derived,s,digest)
        self.assertTrue(any(x['recipe_status']=='unresolved-ps-link' for x in out['pmgr']['source_recipes']))
        record=s['pmgr']['records'][2];raw=bytearray.fromhex(record['raw48_hex']);raw[0]|=16;record['raw48_hex']=raw.hex()
        out=m.qualify(source,derived,s,digest)
        self.assertTrue(any(x['recipe_status']=='virtual-no-power-register-operation' for x in out['pmgr']['source_recipes']))
        # Source filter's group byte is offset19, not legacy psreg_idx byte11.
        nodes,description=filter_fixture();nodes['/arm-io/aic']['aic-iack-offset']=struct.pack('<Q',16);del nodes['/arm-io/pmgr']['ps-regs']
        nodes['/arm-io/pmgr']['ps-groups']=bytes(36)
        records=[]
        for i,device in enumerate([301,302,303]):
            raw=bytearray(row(device,(301,302) if device==303 else (0,0),ps=99));raw[19]=i;raw[16]=4;records.append(bytes(raw))
        nodes['/arm-io/pmgr']['devices']=b''.join(records)
        nodes['/arm-io/dcp/iop-dcp-nub']['segment-ranges']=b''
        s=legacy_filtered(nodes,description,'a'*64)
        out=m.qualify(source,derived,s,digest)
        self.assertEqual(out['pmgr']['selected_ps_property'],'ps-groups')
        self.assertEqual([r['source_offset'] for r in out['pmgr']['source_records']],[4,4,4])

    def test_u8_selection_overflow_offset_width_and_missing_closure(self):
        source,derived,s,digest=case()
        # An 8-byte AIC offset is source exact; accepting/truncating a u32 is wrong.
        s['controllers'][0]['properties']['aic-iack-offset']['hex']=struct.pack('<I',16).hex()
        with self.assertRaises(Invalid):m.qualify(source,derived,s,digest)
        source,derived,s,digest=case()
        s['controllers'][0]['properties']['aic-iack-offset']['hex']=struct.pack('<Q',1<<40).hex()
        self.assertFalse(m.qualify(source,derived,s,digest)['controllers'][0]['ack_offset_in_selected_reg'])
        source,derived,s,digest=case();s['pmgr']['records'].pop(0)
        self.assertFalse(m.qualify(source,derived,s,digest)['pmgr']['id_parent_closure_qualified'])
        source,derived,s,digest=case();s['pmgr']['ps_rows'][2]['raw12_hex']=struct.pack('<III',0,0xffffffff,0).hex()
        self.assertTrue(any(r['recipe_status']=='unresolved-ps-link' for r in m.qualify(source,derived,s,digest)['pmgr']['source_recipes']))
        # Build a complete source-filtered u8-ID closure with distinct first id1s.
        source,derived,s,digest=case();nodes,description=filter_fixture()
        nodes['/arm-io/aic']['aic-iack-offset']=struct.pack('<Q',16)
        nodes['/arm-io/dcp']['clock-gates']=struct.pack('<I',3)
        props={n['path']:n['properties'] for n in source['nodes']};props['/arm-io/dcp']['clock-gates']=cells(3)
        derived,digest=bound(source)
        records=[]
        for i in [1,2,3]:
            r=bytearray(row(900+i,ps=i-1,id1=i))
            r[4:6]=bytes([1,2]) if i==3 else bytes(2);records.append(bytes(r))
        nodes['/arm-io/pmgr']['devices']=b''.join(records)
        nodes['/arm-io/dcp/iop-dcp-nub']['segment-ranges']=b''
        s=legacy_filtered(nodes,description,'a'*64)
        out=m.qualify(source,derived,s,digest)
        self.assertEqual(out['pmgr']['selected_id_width'],8)
        self.assertTrue(out['pmgr']['id_parent_closure_qualified'])
        self.assertEqual({r['device_id'] for r in out['pmgr']['source_records']},{1,2,3})

    def test_cli_private_copies_and_no_public_technical_values(self):
        source,derived,s,digest=case()
        with tempfile.TemporaryDirectory() as tmp:
            tmp=Path(tmp);raw=json.dumps(source).encode();derived['input_sha256']=hashlib.sha256(raw).hexdigest()
            for name,value in [('input',source),('resources',derived),('sidecar',s)]:
                (tmp/name).write_text(json.dumps(value))
            stdout=io.StringIO()
            with redirect_stdout(stdout):status=m.main(['--input',str(tmp/'input'),'--resources',str(tmp/'resources'),'--sidecar',str(tmp/'sidecar'),'--private-out',str(tmp/'out')])
            self.assertEqual(status,0);self.assertNotIn(digest,stdout.getvalue())
            self.assertEqual(json.loads(stdout.getvalue()),{'qualification':'historical-only','ownership_open':False,'runtime_usable':False})
            self.assertEqual((tmp/'out').stat().st_mode&0o777,0o700)
            self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in (tmp/'out').iterdir()))
            self.assertEqual((tmp/'input').read_bytes(),(tmp/'out/input.json').read_bytes())


if __name__=='__main__':unittest.main()
