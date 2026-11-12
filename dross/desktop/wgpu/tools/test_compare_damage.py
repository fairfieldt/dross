"""Synthetic log fixtures; not physical evidence."""
import importlib.util,tempfile,unittest
from pathlib import Path
spec=importlib.util.spec_from_file_location('damage',Path(__file__).with_name('compare-damage.py'));m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
def fixture(mode='gpu'):
    count=12 if mode=='verify' else 480
    lines=['composition session: PASS',f'damage cohort: {mode} completed frames=1 source='+40*'a',f'composition workload: PASS {count*3} acknowledged frames, source='+40*'a','damage-csv: '+','.join(m.HEADER)]
    row={k:1 for k in m.HEADER};row.update(mode=mode,frame=0,timestamp_ns=10,readback_fallback=0,total_ns=999,renderer_total_ns=123)
    lines.append('damage-csv: '+','.join(str(row[k]) for k in m.HEADER))
    cells,whole=(4,8)if mode=='verify' else(120,360)
    for c in range(3):
        for f in range(count):
            phase='cell'if f<cells else'whole'if f<whole else'recreate'
            lines.append(f'composition-client-csv: {c},{f},{phase},{c*count+f+1},5')
    return '\n'.join(lines)
class Damage(unittest.TestCase):
    def read(self,text,mode='gpu'):
        root=Path(__file__).resolve().parents[4]/'target';root.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='damage-parser-',dir=root)as folder:
            path=Path(folder)/'synthetic.log';path.write_text(text);return m.damage(path,mode)
    def test_callback_and_renderer_total_are_distinct(self):
        r=self.read(fixture());self.assertEqual(r['costs']['total_ns']['median_ns'],999);self.assertEqual(r['costs']['renderer_total_ns']['median_ns'],123)
    def test_complete_short_verification_is_distinct_from_benchmark(self):
        r=self.read(fixture('verify'),'verify');self.assertEqual(r['client_roundtrip']['cell']['count'],12)
        with self.assertRaises(AssertionError): self.read(fixture('verify'),'gpu')
    def test_zero_gpu_and_verify_submission_timing_is_rejected(self):
        for mode in ('gpu','verify'):
            text=fixture(mode).splitlines()
            at=m.HEADER.index('all_max_submission_ns')
            row=text[4].split('damage-csv: ',1)[1].split(',');row[at]='0'
            text[4]='damage-csv: '+','.join(row)
            with self.subTest(mode=mode),self.assertRaisesRegex(AssertionError,'positive GPU'):
                self.read('\n'.join(text),mode)
    def test_incomplete_duplicate_and_wrong_source_are_rejected(self):
        for text in [fixture().replace('composition session: PASS',''),fixture()+'\ncomposition-client-csv: 0,0,cell,1,5',fixture().replace('source='+40*'a','source='+40*'b',1)]:
            with self.subTest(),self.assertRaises(AssertionError):self.read(text)
if __name__=='__main__':unittest.main()
