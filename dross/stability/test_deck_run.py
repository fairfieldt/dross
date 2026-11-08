import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import deck_run


class Fake:
    def __init__(self, fail=None, observation=None):
        self.calls = []; self.fail = fail; self.observation = observation or {'returned': True, 'boot_id': 'new', 'native_seen': True, 'source_matches': True}
    def action(self, name, config, image=None):
        self.calls.append(name)
        if self.fail == name: raise RuntimeError('injected '+name)
        if self.fail == 'lost-stage' and name == 'stage': raise deck_run.RemoteUncertain('lost SSH')
        if self.fail == 'timeout-stage' and name == 'stage': raise subprocess.TimeoutExpired('ssh', 1)
        if name == 'baseline': return {'boot_id': 'old', 'efibootmgr': 'BootOrder: 0000\nBootD030* existing\n'}
        if name == 'stage': return {'efi_entry': config['entry']}
        if name == 'restore': return {'restored': True}
    def reboot(self): self.calls.append('reboot'); return {'exit_code': 0}
    def observe(self, *args): self.calls.append('observe'); return self.observation


class DeckRunTests(unittest.TestCase):
    def run_case(self, backend, interrupt=lambda: False):
        temporary = tempfile.TemporaryDirectory(); self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        manifest = {'source_commit_claimed': 'a'*40, 'duration_seconds': 5,
                    'artifacts': [{'sha256': 'b'*64, 'size': 123}]}
        result = deck_run.execute(manifest, root/'image', root, backend, interrupt)
        self.assertEqual(json.loads((root/'result.json').read_text()), result)
        return result

    def test_success_records_fresh_baseline_and_restoration(self):
        fake = Fake(); result = self.run_case(fake)
        self.assertEqual(fake.calls, ['baseline', 'stage', 'reboot', 'observe', 'restore'])
        self.assertEqual(result['entry'], 'D031')
        self.assertTrue(result['safe_to_release']); self.assertEqual(result['status'], 'pass')

    def test_stage_failure_attempts_restore_but_retains_failure(self):
        fake = Fake(fail='stage'); result = self.run_case(fake)
        self.assertEqual(fake.calls, ['baseline', 'stage', 'restore'])
        self.assertTrue(result['safe_to_release']); self.assertEqual(result['status'], 'fail')

    def test_lost_ssh_and_stage_timeout_never_race_remote_cleanup(self):
        for failure in ('lost-stage', 'timeout-stage'):
            fake = Fake(fail=failure); result = self.run_case(fake)
            self.assertEqual(fake.calls, ['baseline', 'stage'])
            self.assertFalse(result['safe_to_release'])

    def test_boot_timeout_without_ssh_retains_lease(self):
        fake = Fake(observation={'returned': False, 'old_linux_responsive': False})
        result = self.run_case(fake)
        self.assertNotIn('restore', fake.calls); self.assertFalse(result['safe_to_release'])

    def test_reboot_never_left_old_linux_restores_but_fails(self):
        fake = Fake(observation={'returned': False, 'old_linux_responsive': True})
        result = self.run_case(fake)
        self.assertIn('restore', fake.calls); self.assertTrue(result['safe_to_release'])
        self.assertEqual(result['status'], 'fail')

    def test_restore_failure_holds_lease(self):
        fake = Fake(fail='restore'); result = self.run_case(fake)
        self.assertFalse(result['safe_to_release']); self.assertEqual(result['status'], 'fail')

    def test_interruption_after_staging_restores_without_reboot(self):
        fake = Fake(); values = iter([False, True])
        result = self.run_case(fake, lambda: next(values, True))
        self.assertEqual(fake.calls, ['baseline', 'stage', 'restore'])
        self.assertTrue(result['safe_to_release']); self.assertEqual(result['status'], 'fail')

    def test_missing_native_source_fails_even_with_safe_restore(self):
        fake = Fake(observation={'returned': True, 'native_seen': True, 'source_matches': False})
        result = self.run_case(fake)
        self.assertTrue(result['safe_to_release']); self.assertEqual(result['status'], 'fail')


if __name__ == '__main__': unittest.main()
