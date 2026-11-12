"""Synthetic private evidence-capsule tests; no hardware or native snapshots."""
import copy
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from contextlib import redirect_stdout
import dcp_capsule as m
from dcp_handoff import Invalid
from dcp_resources import enrich
from test_dcp_resources import native_shape_fixture,cells,words


def inputs():
    value=native_shape_fixture();nodes={n['path']:n['properties'] for n in value['nodes']}
    nodes['/arm-io/dcp']['reg']=words(0x1800,0x9000,0xb000,0x100)
    nodes['/arm-io/aic']['AAPL,phandle']=cells(10)
    nodes['/arm-io/aic']['#interrupt-cells']=cells(1)
    nodes['/arm-io/dcp']['interrupt-parent']=cells(10)
    nodes['/arm-io/dcp']['interrupts']=cells(100,101,102,103)
    nodes['/arm-io/dcp']['clock-gates']=cells(0x10020003)
    nodes['/arm-io/dcp']['power-gates']=cells(0x10020003)
    return value


def bound(value):
    raw=json.dumps(value).encode();digest=hashlib.sha256(raw).hexdigest()
    derived=enrich(value);derived['input_sha256']=digest
    return derived,digest


class Capsule(unittest.TestCase):
    def test_source_bindings_dependencies_and_no_authority(self):
        source=inputs();original=copy.deepcopy(source);derived,digest=bound(source)
        out=m.capsule(source,derived,digest)
        self.assertEqual(source,original)
        self.assertEqual([b['evidence_status'] for b in out['source_bindings']],['source-consumer-description']*3)
        self.assertEqual(out['source_bindings'][0]['source_subregions'],m.ASC_SUBREGIONS)
        self.assertTrue(any(r['node']=='/arm-io/dcp' and r['reg_index']==1 for r in out['unassigned_registers']))
        irq=next(x for x in out['interrupt_dependencies'] if x['node']=='/arm-io/dcp')
        self.assertEqual([s['controller_local_cells'] for s in irq['specifiers']],[[100],[101],[102],[103]])
        self.assertFalse(irq['route_allowed']);self.assertFalse(irq['controller_compatible_qualified'])
        gate=out['pmgr_dependencies'][0]['entries'][0]
        self.assertEqual((gate['die_id'],gate['device_id'],gate['uninterpreted_bits']),(1,3,0x20000))
        self.assertFalse(out['retained_backing_requirements']['evidence_attached'])
        self.assertFalse(out['lifetime']['session_receipt_attached'])
        self.assertEqual(out['authority'],[])
        self.assertFalse(out['ownership_open']);self.assertFalse(out['runtime_usable']);self.assertFalse(out['live_fdt_enriched'])
        out['source_bindings'][0]['source_subregions'][0]['bytes']=0
        self.assertEqual(m.capsule(source,derived,digest)['source_bindings'][0]['source_subregions'][0]['bytes'],4)

    def test_stale_tampered_or_escalated_derived_evidence_rejected(self):
        source=inputs();derived,digest=bound(source)
        for key,value in [('input_sha256','0'*64),('ownership_open',True),('runtime_usable',True),('live_fdt_enriched',True),('schema',True)]:
            bad=copy.deepcopy(derived);bad[key]=value
            with self.assertRaises(Invalid):m.capsule(source,bad,digest)
        bad=copy.deepcopy(derived);bad['register_descriptions'][0]['physical_address']+=16
        with self.assertRaises(Invalid):m.capsule(source,bad,digest)
        bad=copy.deepcopy(derived);bad['authority']=['MMIO']
        with self.assertRaises(Invalid):m.capsule(source,bad,digest)
        source['nodes'][1]['properties']['ranges']=words(0x1000,0x600000000,0x10000)
        with self.assertRaises(Invalid):m.capsule(source,derived,digest)

    def test_unknown_or_ambiguous_interrupts_never_get_converted(self):
        for mode in ['duplicate','missing','width-two','bad-width','bad-parent']:
            source=inputs();nodes={n['path']:n['properties'] for n in source['nodes']}
            if mode=='duplicate':nodes['/arm-io/pmgr']['AAPL,phandle']=cells(10)
            if mode=='missing':del nodes['/arm-io/aic']['AAPL,phandle']
            if mode=='width-two':nodes['/arm-io/aic']['#interrupt-cells']=cells(2)
            if mode=='bad-width':nodes['/arm-io/aic']['#interrupt-cells']=cells(0)
            if mode=='bad-parent':nodes['/arm-io/dcp']['interrupt-parent']='00'
            derived,digest=bound(source)
            if mode in ['bad-width','bad-parent']:
                with self.assertRaises(Invalid):m.capsule(source,derived,digest)
            else:
                irq=m.capsule(source,derived,digest)['interrupt_dependencies'][0]
                self.assertFalse(irq['route_allowed'])
                if mode=='width-two':self.assertEqual([s['controller_local_cells'] for s in irq['specifiers']],[[100,101],[102,103]])
                else:self.assertEqual(irq['reason'],'missing-or-ambiguous-phandle')

    def test_short_layout_is_unresolved_and_private_cli_preserves_inputs(self):
        source=inputs();nodes={n['path']:n['properties'] for n in source['nodes']}
        nodes['/arm-io/dcp']['reg']=words(0x1800,0x100)
        derived,digest=bound(source)
        self.assertEqual(m.capsule(source,derived,digest)['source_bindings'][0]['reason'],'short-source-layout-extent')
        with tempfile.TemporaryDirectory() as tmp:
            tmp=Path(tmp);raw=json.dumps(source).encode();(tmp/'input').write_bytes(raw)
            (tmp/'derived').write_text(json.dumps(derived))
            stdout=io.StringIO()
            with redirect_stdout(stdout):status=m.main(['--input',str(tmp/'input'),'--resources',str(tmp/'derived'),'--private-out',str(tmp/'out')])
            self.assertEqual(status,0);self.assertNotIn(digest,stdout.getvalue())
            self.assertEqual((tmp/'out'/'input.json').read_bytes(),raw)
            self.assertTrue(all(p.stat().st_mode&0o777==0o600 for p in (tmp/'out').iterdir()))
            self.assertEqual((tmp/'out').stat().st_mode&0o777,0o700)


if __name__=='__main__':unittest.main()
