"""Schema2 RAM/raw-field mutation tests. All bytes are synthetic."""
import copy
import hashlib
import json
import struct
import unittest

import dcp_sidecar_qualify as m
from dcp_handoff import BOOT_SIZES,Invalid,boot_metadata
from test_dcp_handoff import boot
from test_dcp_sidecar_qualify import case


def fixture(revision=2,physical=0x800000000,memory=0x10000000,actual=0x10000000):
    source,derived,s,digest=case()
    raw=bytearray(boot(b'fixture!',revision))
    struct.pack_into('<Q',raw,16,physical);struct.pack_into('<Q',raw,24,memory)
    struct.pack_into('<Q',raw,len(raw)-8,actual)
    metadata=boot_metadata(bytes(raw),revision,[(0x800000000,0xe00000000)])
    s['schema']=2;b=s['backing'];b['bootargs_ram_envelope']=metadata['ram']
    b['bootargs_framebuffer']=metadata['framebuffer']
    b['vram_reg']={'present':True,'byte_offset':0,'hex':struct.pack('<QQ',0x800300000,0x2000000).hex()}
    b['bootargs_ram_source']={'revision':revision,'file_bytes':len(raw),'file_sha256':hashlib.sha256(raw).hexdigest(),
        'fields':{name:{'byte_offset':offset,'hex':bytes(raw[offset:offset+8]).hex()} for name,offset in
            [('physical_base',16),('memory_size',24),('actual_memory_size',len(raw)-8)]},
        'derivation':m.V2_RAM_DERIVATION,'collector_allowlist':copy.deepcopy(m.V2_COLLECTOR_ALLOWLIST)}
    b['raw_carveout_properties']=[{'region_id':c['region_id'],'node':'/chosen/carveout-memory-map',
        'property':'region-id-'+str(c['region_id']),'byte_offset':0,'raw16_hex':struct.pack('<QQ',c['physical'],c['bytes']).hex()} for c in b['carveouts']]
    return source,derived,s,digest


class Bounds(unittest.TestCase):
    def test_supported_revisions_raw_membership_and_all_live_closures(self):
        for revision in BOOT_SIZES:
            source,derived,s,digest=fixture(revision);saved=copy.deepcopy(s)
            out=m.qualify(source,derived,s,digest)
            self.assertEqual(s,saved)
            b=out['backing'];self.assertTrue(b['ram_envelope_present']);self.assertTrue(b['independent_ram_bounds_qualified'])
            self.assertTrue(b['carveout_raw_property_bytes_present']);self.assertEqual(b['checked_carveout_count'],5)
            self.assertEqual(b['checked_segment_count'],1)
            self.assertTrue(b['reported_framebuffer_span_bounded']);self.assertTrue(b['reported_vram_span_bounded'])
            self.assertFalse(b['bootargs_file_identity_independently_rehashed']);self.assertFalse(b['live_custody_qualified'])
            self.assertFalse(b['exclusive_allocation_or_custody_qualified'])
            for field in ['ownership_open','runtime_usable','live_fdt_enriched','current_live_state']:self.assertFalse(out[field])
            self.assertTrue(all(not x['route_allowed'] for x in out['interrupt_references']))
            self.assertTrue(all(not x['live_sid_or_tables_qualified'] for x in out['mapper_records']))
            self.assertFalse(out['pmgr']['power_operation_allowed'])
            self.assertFalse(out['session_reference_opened_or_attested'])
            self.assertEqual(out['release_policy'],'retain-uncertain-backing-no-implicit-reclaim')

    def test_actual_size_precedence_and_zero_actual_fallback(self):
        source,derived,s,digest=fixture(physical=0x800040000,memory=0x10000000,actual=0)
        out=m.qualify(source,derived,s,digest)
        self.assertEqual(out['backing']['derived_ram_envelope'],[0x800000000,0x10040000])
        source,derived,s,digest=fixture(memory=0x10000000,actual=0x20000000)
        self.assertEqual(m.qualify(source,derived,s,digest)['backing']['derived_ram_envelope'][1],0x20000000)

    def test_missing_or_unsupported_provenance_refused(self):
        source,derived,s,digest=fixture()
        for key in ['bootargs_ram_source','bootargs_ram_envelope','raw_carveout_properties']:
            bad=copy.deepcopy(s);del bad['backing'][key]
            with self.assertRaises((Invalid,KeyError)):m.qualify(source,derived,bad,digest)
        changes=[lambda w:w.update(revision=4),lambda w:w.update(revision=True),lambda w:w.update(file_bytes=384),
            lambda w:w.update(file_sha256='bad'),lambda w:w.update(derivation='assume-24GB'),
            lambda w:w.update(collector_allowlist=[[0,1<<64]]),
            lambda w:w['fields']['physical_base'].update(byte_offset=8),
            lambda w:w['fields']['actual_memory_size'].update(byte_offset=376),
            lambda w:w['fields']['memory_size'].update(hex='00'),
            lambda w:w['fields'].pop('actual_memory_size')]
        for change in changes:
            bad=copy.deepcopy(s);change(bad['backing']['bootargs_ram_source'])
            with self.assertRaises((Invalid,KeyError)):m.qualify(source,derived,bad,digest)
        for schema in [0,3,True]:
            bad=copy.deepcopy(s);bad['schema']=schema
            with self.assertRaises(Invalid):m.qualify(source,derived,bad,digest)

    def test_range_overflow_coordinated_mutations_and_raw_binding_refused(self):
        source,derived,s,digest=fixture()
        changes=[lambda b:b.update(bootargs_ram_envelope=[0x800000000,0x600000000]),
            lambda b:b['bootargs_ram_source']['fields']['actual_memory_size'].update(hex=struct.pack('<Q',(1<<64)-1).hex()),
            lambda b:b['bootargs_ram_source']['fields']['memory_size'].update(hex=bytes(8).hex()),
            lambda b:b['raw_carveout_properties'][0].update(raw16_hex=bytes(16).hex()),
            lambda b:b['raw_carveout_properties'][0].update(byte_offset=8),
            lambda b:b['raw_carveout_properties'][0].update(property='region-id-50'),
            lambda b:b['raw_carveout_properties'].pop(),
            lambda b:b['raw_carveout_properties'].__setitem__(1,copy.deepcopy(b['raw_carveout_properties'][0])),
            lambda b:b['bootargs_framebuffer'].update(base=0x1000,bounded_in_ram=True),
            lambda b:b['bootargs_framebuffer'].update(stride=1<<63,height=4),
            lambda b:b['vram_reg'].update(hex=struct.pack('<QQ',0x1000,0x1000).hex())]
        for change in changes:
            bad=copy.deepcopy(s);change(bad['backing'])
            with self.assertRaises((Invalid,KeyError)):m.qualify(source,derived,bad,digest)
        # Mutate both decoded/raw carveout views consistently: range membership still rejects it.
        bad=copy.deepcopy(s);b=bad['backing'];b['carveouts'][0]['physical']=0x7fffff000
        b['raw_carveout_properties'][0]['raw16_hex']=struct.pack('<QQ',0x7fffff000,b['carveouts'][0]['bytes']).hex()
        with self.assertRaises(Invalid):m.qualify(source,derived,bad,digest)
        # Mutate both segment views: raw self-consistency alone is insufficient.
        bad=copy.deepcopy(s);b=bad['backing'];b['segments'][0]['physical']=0x910000000
        raw=bytearray.fromhex(bad['asc_ordered_first_child']['segment_ranges']['hex']);struct.pack_into('<Q',raw,0,0x910000000)
        bad['asc_ordered_first_child']['segment_ranges']['hex']=raw.hex()
        with self.assertRaises(Invalid):m.qualify(source,derived,bad,digest)

    def test_reviewed_schema2_producer_interoperability(self):
        import dcp_sidecar
        from test_dcp_sidecar import fixture as raw_fixture
        source,derived,s,digest=fixture()
        nodes,description=raw_fixture();raw=boot(b'fixture!',2)
        description['boot']=boot_metadata(raw,2,[(0x800000000,0xe00000000)])
        description['carveouts']=copy.deepcopy(s['backing']['carveouts'])
        description['segments']=copy.deepcopy(s['backing']['segments'])
        nodes['/arm-io/aic']['aic-iack-offset']=struct.pack('<Q',16)
        nodes['/arm-io/dcp/iop-dcp-nub']['segment-ranges']=bytes.fromhex(s['asc_ordered_first_child']['segment_ranges']['hex'])
        nodes['/vram']['reg']=bytes.fromhex(s['backing']['vram_reg']['hex'])
        nodes['/chosen/carveout-memory-map']={r['property']:bytes.fromhex(r['raw16_hex']) for r in s['backing']['raw_carveout_properties']}
        produced=dcp_sidecar.filtered(nodes,description,'a'*64,bootargs_raw=raw)
        self.assertEqual(produced['schema'],2)
        self.assertTrue(m.qualify(source,derived,produced,digest)['backing']['independent_ram_bounds_qualified'])
        produced['backing']['bootargs_ram_source']=None
        with self.assertRaises(Invalid):m.qualify(source,derived,produced,digest)
        # Coordinated producer-style RAM changes must still respect the normal
        # boot mapping and finite-u64 envelope; no guessed/default span helps.
        for fields,envelope in [({'actual_memory_size':1},[0x800000000,1]),
            ({'physical_base':0x800040000,'actual_memory_size':0,'memory_size':(1<<64)-1},[0x800000000,(1<<64)-1+0x40000])]:
            bad=copy.deepcopy(s);bad['backing']['bootargs_ram_envelope']=envelope
            for name,value in fields.items():bad['backing']['bootargs_ram_source']['fields'][name]['hex']=struct.pack('<Q',value).hex()
            with self.assertRaises(Invalid):m.qualify(source,derived,bad,digest)

    def test_schema1_remains_unqualified_even_with_schema2_fields(self):
        source,derived,s,digest=fixture();s['schema']=1
        out=m.qualify(source,derived,s,digest)
        self.assertFalse(out['backing']['independent_ram_bounds_qualified'])
        self.assertFalse(out['backing']['ram_envelope_present'])
        self.assertIn('missing-backing-RAM-envelope-and-raw-carveout-binding',out['blockers'])


if __name__=='__main__':unittest.main()
