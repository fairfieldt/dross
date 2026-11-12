"""Synthetic parser fixtures only; never substitute these logs for hardware evidence."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('comparison', Path(__file__).with_name('compare-composition.py'))
comparison = importlib.util.module_from_spec(spec)
spec.loader.exec_module(comparison)


def fixture(mode='gpu', submission=1000, source='a'*40):
    text = 'composition session: PASS\ncomposition workload: PASS 1440 acknowledged frames, source='+source+'\n'
    text += f'composition cohort: {mode} completed frames=1 source={source}\n'
    text += f'composition-csv: {mode},0,100,2,3,4,10,{submission}\n'
    for cycle in range(3):
        for frame in range(480):
            phase = 'cell' if frame<120 else 'whole' if frame<360 else 'recreate'
            text += f'composition-client-csv: {cycle},{frame},{phase},{1000+cycle*480+frame},25\n'
    return text


class Parser(unittest.TestCase):
    def parse(self, text):
        # Task-owned temporary fixtures under target; TemporaryDirectory removes them.
        root = Path(__file__).resolve().parents[4]/'target'
        root.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='composition-parser-',dir=root) as folder:
            path=Path(folder)/'synthetic.log'
            path.write_text(text)
            return comparison.read(path,'gpu')

    def test_complete_log_reports_each_phase_without_a_win_verdict(self):
        result=self.parse(fixture())
        self.assertEqual(result['client_roundtrip']['cell']['count'],360)
        self.assertEqual(result['client_roundtrip']['whole']['count'],720)
        self.assertEqual(result['client_roundtrip']['recreate']['count'],360)
        self.assertEqual(result['callback_total']['median_ns'],10)
        self.assertNotIn('winner',result)

    def test_incomplete_or_duplicate_workload_is_rejected(self):
        for text in [fixture().replace('composition session: PASS',''),
                     fixture()+'composition-client-csv: 0,0,cell,1000,25\n',
                     fixture().replace('composition-client-csv: 0,0,cell,1000,25\n','')]:
            with self.subTest(),self.assertRaises(AssertionError): self.parse(text)

    def test_unknown_or_mixed_source_is_rejected(self):
        for text in [fixture(source='unrecorded'),fixture().replace('source='+'a'*40,'source='+'b'*40,1)]:
            with self.subTest(),self.assertRaises(AssertionError): self.parse(text)

    def test_over_budget_or_absent_completion_timing_is_rejected(self):
        for duration in [0,2_000_000_000]:
            with self.subTest(),self.assertRaises(AssertionError): self.parse(fixture(submission=duration))


if __name__=='__main__': unittest.main()
