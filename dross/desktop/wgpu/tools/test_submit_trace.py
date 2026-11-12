"""Synthetic trace controls, never GPU evidence."""
import importlib.util,unittest
from pathlib import Path
s=importlib.util.spec_from_file_location('trace',Path(__file__).with_name('summarize-submit-trace.py'));m=importlib.util.module_from_spec(s);s.loader.exec_module(m)
def fixture():
    rows=[];ident=0
    for sample,cls in [(0,1),(1,2)]:
        for kind,begin,end,op,request,submission in [(1,0,100,0,0,0),(2,1,99,3,0,1),(3,2,90,0,0,1),(4,10,70,0,0,1),(5,72,85,0,0,1),(6,20,60,999,0,1),(7,21,59,11,123+sample,1),(8,21,24,11,123+sample,1),(10,25,29,11,123+sample,1),(11,30,50,11,123+sample,1),(12,51,54,11,123+sample,1),(9,55,59,11,123+sample,1)]:
            ident+=1;rows.append([sample,submission,kind,op,request,ident,begin,end])
    lines=['submit-trace: version=1 samples=2 records=24 dropped=0 capacity=8192','submit-trace-sample: 0,6,1,1,1,3','submit-trace-sample: 1,124,2,1,1,3','submit-trace-csv: '+','.join(m.HEADER)]
    return '\n'.join(lines+['submit-trace-csv: '+','.join(map(str,r))for r in rows])
class Trace(unittest.TestCase):
    def test_nested_split_is_disjoint_and_failed_workload_stays_failed(self):
        r=m.summarize(fixture());self.assertFalse(r['workload_complete']);self.assertFalse(r['clean_supervisor']);x=r['samples'][0]['submissions'][0]
        self.assertEqual((x['preparation_ns'],x['raw_vk_ns'],x['post_submit_ns']),(8,60,20));self.assertEqual(sum(x[k]for k in ['preparation_ns','raw_vk_ns','post_submit_ns']),x['core_ns'])
    def test_missing_overflow_duplicate_and_bad_request_are_rejected(self):
        for text in [fixture().replace('dropped=0','dropped=1'),fixture().replace('samples=2','samples=1'),fixture()+'\n'+fixture().splitlines()[-1],fixture().replace(',11,123,',',11,999,',1),fixture().replace('0,6,1,1,1,3','0,4,1,0,1')]:
            with self.subTest(),self.assertRaises(AssertionError):m.summarize(text)
    def test_cpu_geometry_shape_and_protected_sources_are_unchanged(self):
        root=Path(__file__).resolve().parents[4]
        import subprocess
        protected=['dross/kernel','dross/abi','dross/user','dross/desktop/native','dross/desktop/core','dross/desktop/wgpu/src/composition.wgsl','dross/desktop/wgpu/src/composition_load.rs','dross/desktop/wgpu/src/composition_session.rs']
        self.assertEqual(subprocess.check_output(['git','-C',str(root),'diff','194bf0e1','--',*protected],text=True),'')
if __name__=='__main__':unittest.main()
