"""Synthetic technical metadata only; optional manually hash-checked own DTB cache."""
from pathlib import Path
import struct
import sys
import unittest
import ans_qualify_filtered as m
import hashlib
import os

HERE = Path(__file__).resolve().parent
# The pinned J413 DTB from a host-setup.py build (or DROSS_J413_DTB); used only if it hashes to m.DTB.
CANDIDATES = [os.environ.get('DROSS_J413_DTB'), HERE.parents[1] / 'target/independent-tools/t8112-j413.dtb',
              HERE.parents[2] / 'target/apple-m2/t8112-j413.dtb']
DTB = next((data for data in (Path(c).read_bytes() for c in CANDIDATES if c and Path(c).is_file())
            if hashlib.sha256(data).hexdigest() == m.DTB), None)

def cells(*v):return struct.pack('<'+'I'*len(v),*v).hex()
def regs(*v):return b''.join(struct.pack('<QQ',*r) for r in v).hex()
def fixture():
    nodes=[{'path':p,'properties':{'AAPL,phandle':cells(i+1)}} for i,p in enumerate(sorted(m.PATHS))]
    n={v['path']:v['properties'] for v in nodes}
    for p in ['/','/arm-io']:n[p].update({'#address-cells':cells(2),'#size-cells':cells(2)})
    n['/arm-io']['ranges']=struct.pack('<QQQ',0,0x200000000,0x100000000).hex()
    n['/arm-io/ans'].update({'reg':regs((0x77400000,0x6c000),(0,0),(0,0),(0x7bcc0000,0x60000),(0,0),(0,0),(0,0)),
      'interrupts':cells(718,717,720,719,724),'interrupt-parent':n['/arm-io/aic']['AAPL,phandle'],
      'clock-gates':cells(125),'power-gates':cells(125),'clock-ids':cells(333,332,334)})
    n['/arm-io/sart-ans']['reg']=regs((0x7bc50000,0xc000))
    n['/arm-io/pmgr']['reg']=regs((0x3b700000,0xcc000))
    n['/arm-io/aic'].update({'reg':regs((0x3b0c0000,0x20000)),'#interrupt-cells':cells(1),'#address-cells':cells(0)})
    return {'schema':1,'kind':'ans-filtered-native57-adt','board':{'model':'Mac14,2','target':'J413'},
      'm1n1_revision':m.PIN,'current_live_state':False,'ownership_open':False,'fdt_supplied':False,
      'nodes':nodes,'claimed_snapshot_sha256':'a'*64}

class Qualifier(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if DTB is None:
            raise unittest.SkipTest('needs the pinned J413 DTB (host-setup.py output, or DROSS_J413_DTB)')

    def test_source_roles_and_extent_intersections_are_not_live_admission(self):
        r=m.qualify(fixture(),DTB)
        self.assertEqual(r['roles']['nvme'],(0x27bcc0000,0x60000))
        self.assertEqual(r['roles']['sart'],(0x27bc50000,0xc000))
        self.assertEqual(r['mailbox_excluded'],(0x277408000,0x4000))
        self.assertEqual([v[0] for v in r['pages']],['control','boot','asc','sart'])
        for key in ['clock_state','power_state']:self.assertEqual(r[key],'unobserved')
        self.assertEqual(r['custody'],'unestablished');self.assertFalse(r['ownership_open'])
    def test_same_translation_overlap_allowed_conflicting_overlap_rejected(self):
        v=fixture();p=next(n for n in v['nodes'] if n['path']=='/arm-io')['properties']
        p['ranges']+=struct.pack('<QQQ',0,0x200000000,0x100000000).hex()
        m.qualify(v,DTB)
        p['ranges']+=struct.pack('<QQQ',0,0x300000000,0x100000000).hex()
        with self.assertRaises(m.h.Invalid):m.qualify(v,DTB)
    def test_unknown_private_properties_and_generation_refused(self):
        for key,value in [('serial-number','50524956415445'),('nvme-secure-bar',''),('clock-ids',cells(333,332,335))]:
            v=fixture();next(n for n in v['nodes'] if n['path']=='/arm-io/ans')['properties'][key]=value
            with self.assertRaises(m.h.Invalid):m.qualify(v,DTB)
        for key in ['current_live_state','ownership_open','fdt_supplied']:
            v=fixture();v[key]=True
            with self.assertRaises(m.h.Invalid):m.qualify(v,DTB)
    def test_translated_roles_links_and_bounded_spans(self):
        for path,key,value in [('/arm-io/ans','interrupt-parent',cells(0)),('/arm-io/ans','reg',regs((0x77400001,0x6c000),(0,0),(0,0),(0x7bcc0000,0x60000),(0,0),(0,0),(0,0))),('/arm-io','ranges',struct.pack('<QQQ',0,0x200000000,0x1000).hex()),('/','AAPL,phandle',cells(0)),('/','reg','z')]:
            v=fixture();next(n for n in v['nodes'] if n['path']==path)['properties'][key]=value
            with self.assertRaises(m.h.Invalid):m.qualify(v,DTB)
        bad=bytearray(DTB);bad[-1]^=1
        with self.assertRaises(m.h.Invalid):m.qualify(fixture(),bad)

if __name__=='__main__':
    if len(sys.argv)!=2:raise SystemExit('Supply only the manually hash-checked own canonical DTB cache.')
    DTB=Path(sys.argv.pop()).read_bytes()
    assert m.hashlib.sha256(DTB).hexdigest()==m.DTB
    unittest.main()
