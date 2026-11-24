import json
import os
from pathlib import Path
import tempfile
import unittest

import five_desktop
import five_guard


GOOD = {'warm_reset': True, 'board_identity_verified': True, 'stock_uboot_prompt': True}
ENDED = 'powerd: powerd: Restart requested\n'+'\n'.join(five_desktop.CLEANUP_REQUIRED)


class GuardRecoveryTests(unittest.TestCase):
    def prepare(self, root, *, drained=True):
        out = root/'run'; out.mkdir()
        (out/'inputs.json').write_text(json.dumps({'profile': 'five-desktop'}))
        (out/'result.json').write_text(json.dumps({'phase': 'finished', 'status': 'fail',
            'error': 'original recovery timeout', 'normal_teardown_verified': drained,
            'restoration_verified': False, 'safe_to_release': False}))
        (out/'uart.log').write_text(ENDED)
        (root/'STOP').touch()
        return out

    def test_standard_stop_rechecks_drain_then_recovers_without_erasing_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = self.prepare(Path(tmp)); calls = []
            five_guard.hold_failed_run(out, 42, lambda: calls.append('reset') or GOOD)
            result = json.loads((out/'result.json').read_text())
            self.assertEqual(calls, ['reset'])
            self.assertEqual(result['status'], 'fail')
            self.assertEqual(result['error'], 'original recovery timeout')
            self.assertTrue(result['safe_to_release'] and result['restoration_verified'])
            self.assertEqual(json.loads(Path(result['stop_recovery']).read_text())['ticket'], 42)

    def test_missing_or_stale_drain_retains_custody_without_reset(self):
        for drained, log in ((False, ENDED), (True, 'no cleanup here')):
            with self.subTest(drained=drained), tempfile.TemporaryDirectory() as tmp:
                out = self.prepare(Path(tmp), drained=drained); (out/'uart.log').write_text(log)
                def wait(seconds): raise TimeoutError('still held')
                with self.assertRaisesRegex(TimeoutError, 'still held'):
                    five_guard.hold_failed_run(out, 42, lambda: self.fail('must not reset'), wait)
                self.assertFalse(json.loads((out/'result.json').read_text())['safe_to_release'])
                self.assertEqual(len(list(out.glob('stop-recovery-*.json'))), 1)

    def test_failed_retry_stays_held_until_a_new_stop_requests_another_attempt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); out = self.prepare(root); calls = []; waits = []
            def recover():
                calls.append('reset')
                if len(calls) == 1: raise TimeoutError('firmware not ready')
                return GOOD
            def wait(seconds):
                waits.append(seconds)
                self.assertFalse(json.loads((out/'result.json').read_text())['safe_to_release'])
                self.assertEqual(calls, ['reset'])
                if len(waits) == 2:
                    stop = root/'STOP'; newer = stop.stat().st_mtime_ns+1_000_000
                    os.utime(stop, ns=(newer, newer))
            five_guard.hold_failed_run(out, 42, recover, wait)
            self.assertEqual(calls, ['reset', 'reset'])
            receipts = [json.loads(p.read_text()) for p in out.glob('stop-recovery-*.json')]
            self.assertEqual(sorted(x['status'] for x in receipts), ['fail', 'pass'])

    def test_incomplete_firmware_identity_never_releases(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = self.prepare(Path(tmp))
            def wait(seconds): raise TimeoutError('still held')
            with self.assertRaisesRegex(TimeoutError, 'still held'):
                five_guard.hold_failed_run(out, 42, lambda: {**GOOD, 'board_identity_verified': False}, wait)
            self.assertFalse(json.loads((out/'result.json').read_text())['safe_to_release'])


if __name__ == '__main__': unittest.main()
