import json
from pathlib import Path
import tempfile
import unittest
import five_run

GOOD = {'warm_reset': True, 'board_identity_verified': True, 'stock_uboot_prompt': True}

class Fake:
    def __init__(self, fail=None): self.calls = []; self.fail = fail
    def baseline(self):
        self.calls.append('baseline')
        if self.fail == 'baseline': raise RuntimeError('bad board')
        return GOOD
    def run(self):
        self.calls.append('run')
        if self.fail == 'run': raise TimeoutError('native timeout')
    def recover(self):
        self.calls.append('recover')
        if self.fail == 'recover': raise RuntimeError('JTAG failure')
        return GOOD

class FiveTests(unittest.TestCase):
    def run_case(self, fake, interrupted=lambda: False):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            result = five_run.execute({'source_commit_claimed':'a'*40}, root, fake, interrupted)
            self.assertEqual(result, json.loads((root/'result.json').read_text()))
            return result
    def test_success_requires_initial_and_final_warm_reset(self):
        fake = Fake(); result = self.run_case(fake)
        self.assertEqual(fake.calls, ['baseline', 'run', 'recover'])
        self.assertEqual(result['status'], 'pass'); self.assertTrue(result['safe_to_release'])
    def test_native_or_baseline_failure_still_attempts_warm_recovery(self):
        for fail in ('baseline', 'run'):
            fake = Fake(fail); result = self.run_case(fake)
            self.assertEqual(fake.calls[-1], 'recover'); self.assertEqual(result['status'], 'fail')
            self.assertTrue(result['safe_to_release'])
    def test_failed_recovery_retains_lease(self):
        fake = Fake('recover'); result = self.run_case(fake)
        self.assertFalse(result['safe_to_release']); self.assertEqual(result['status'], 'fail')
    def test_interrupted_before_hardware_does_not_reset(self):
        fake = Fake(); result = self.run_case(fake, lambda: True)
        self.assertEqual(fake.calls, []); self.assertTrue(result['safe_to_release'])
        self.assertEqual(result['status'], 'fail')
    def test_interruption_after_baseline_skips_boot_and_recovers(self):
        fake = Fake(); values = iter([False, True])
        result = self.run_case(fake, lambda: next(values, True))
        self.assertEqual(fake.calls, ['baseline', 'recover']); self.assertEqual(result['status'], 'fail')
        self.assertTrue(result['safe_to_release'])

if __name__ == '__main__': unittest.main()
