"""Synthetic trace controls, never GPU evidence."""
import importlib.util,unittest
from pathlib import Path
s=importlib.util.spec_from_file_location('trace',Path(__file__).with_name('summarize-submit-trace.py'));m=importlib.util.module_from_spec(s);s.loader.exec_module(m)
def fixture():
    rows=[];ident=0
    for sample,cls in [(0,1),(1,2)]:
        for kind,begin,end,op,request,submission in [(1,0,100,0,0,0),(2,1,99,3,0,1),(3,2,90,0,0,1),(4,10,70,0,0,1),(5,72,85,0,0,1),(6,20,60,999,0,1),(7,21,59,15,123+sample,1),(8,21,24,15,123+sample,1),(10,25,29,15,123+sample,1),(11,30,50,15,123+sample,1),(12,51,54,15,123+sample,1),(9,55,59,15,123+sample,1)]:
            ident+=1;rows.append([sample,sample+1,submission,kind,op,request,ident,begin,end])
    lines=['submit-trace: version=2 samples=2 records=24 dropped=0 capacity=8192 foreign=0 stale=0','submit-trace-sample: 0,6,1,1,1,3,1','submit-trace-sample: 1,124,2,1,1,3,2','submit-trace-csv: '+','.join(m.HEADER)]
    return '\n'.join(lines+['submit-trace-csv: '+','.join(map(str,r))for r in rows])
class Trace(unittest.TestCase):
    def test_nested_split_is_disjoint_and_failed_workload_stays_failed(self):
        r=m.summarize(fixture());self.assertFalse(r['workload_complete']);self.assertFalse(r['clean_supervisor']);x=r['samples'][0]['submissions'][0]
        self.assertEqual((x['preparation_ns'],x['raw_vk_ns'],x['post_submit_ns']),(8,60,20));self.assertEqual(sum(x[k]for k in ['preparation_ns','raw_vk_ns','post_submit_ns']),x['core_ns'])
    def test_missing_overflow_duplicate_and_bad_request_are_rejected(self):
        for text in [fixture().replace('dropped=0','dropped=1'),fixture().replace('samples=2','samples=1'),fixture()+'\n'+fixture().splitlines()[-1],fixture().replace(',15,123,',',15,999,',1),fixture().replace('0,6,1,1,1,3,1','0,4,1,0,1')]:
            with self.subTest(),self.assertRaises(AssertionError):m.summarize(text)
    def test_cpu_geometry_shape_and_protected_sources_are_unchanged(self):
        root=Path(__file__).resolve().parents[4]
        import subprocess
        protected=['dross/kernel','dross/abi','dross/user','dross/desktop/native','dross/desktop/core','dross/desktop/wgpu/src/composition.wgsl','dross/desktop/wgpu/src/composition_load.rs','dross/desktop/wgpu/src/composition_session.rs']
        # The controlled owner successor permits these observation/broker paths and documentation; all other user sources remain protected.
        allowed={'dross/user/apple-agxd/OWNER-LATENCY.md','dross/user/apple-agxd/READY-DISPATCH.md','dross/user/apple-agxd/Cargo.toml','dross/user/apple-agxd/src/main.rs','dross/user/apple-agxd/src/owner_service.rs','dross/user/apple-agxd/src/owner_latency.rs','dross/user/apple-agxd/src/service.rs','dross/user/apple-agxd/src/broker.rs','dross/user/apple-agxd/src/broker_tests.rs','dross/user/apple-agxd/tools/check-owner-latency.py'}
        changed=set(subprocess.check_output(['git','-C',str(root),'diff','--name-only','194bf0e1','--','dross/user'],text=True).splitlines())
        self.assertFalse(changed-allowed)
        protected.remove('dross/user')
        self.assertEqual(subprocess.check_output(['git','-C',str(root),'diff','194bf0e1','--',*protected],text=True),'')

class Attribution(unittest.TestCase):
    def test_all_native_records_removed_is_rejected(self):
        text=fixture();lines=text.splitlines();kept=[]
        for line in lines:
            if line.startswith('submit-trace-csv: ') and line!='submit-trace-csv: '+','.join(m.HEADER):
                row=line.split(': ',1)[1].split(',')
                if int(row[m.HEADER.index('kind')])>=6:continue
            kept.append(line)
        reduced='\n'.join(kept).replace('records=24','records=10')
        with self.assertRaisesRegex(AssertionError,'native ioctl/Submit'):m.summarize(reduced)
    def test_orphan_request_phase_is_rejected(self):
        # Keep all valid native coverage; add a phase for an absent request.
        text=fixture().replace('records=24','records=25')
        text+='\nsubmit-trace-csv: '+','.join(map(str,[0,1,1,8,15,99999,25,21,24]))
        with self.assertRaisesRegex(AssertionError,'uncorrelated request'):m.summarize(text)
    def test_missing_phase_is_rejected_while_native_coverage_remains(self):
        lines=fixture().splitlines();removed=False;kept=[]
        for line in lines:
            if not removed and line.startswith('submit-trace-csv: ') and line!='submit-trace-csv: '+','.join(m.HEADER):
                row=line.split(': ',1)[1].split(',')
                if row[m.HEADER.index('kind')]=='12':removed=True;continue
            kept.append(line)
        with self.assertRaisesRegex(AssertionError,'missing/duplicate/non-nested RPC phase'):
            m.summarize('\n'.join(kept).replace('records=24','records=23'))
    def test_foreign_stale_and_token_mismatch_are_nonpasses(self):
        cases=[fixture().replace('foreign=0','foreign=1'),fixture().replace('stale=0','stale=1'),fixture().replace('submit-trace-csv: 0,1,','submit-trace-csv: 0,2,',1)]
        for text in cases:
            with self.subTest(),self.assertRaises(AssertionError):m.summarize(text)

if __name__=='__main__':unittest.main()
