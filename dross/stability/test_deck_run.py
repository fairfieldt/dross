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
    def observe(self, *args):
        self.calls.append('observe'); self.observed_seconds=args[2]; return self.observation


class DeckRunTests(unittest.TestCase):
    def run_case(self, backend, interrupt=lambda: False, profile='deck-boot'):
        temporary = tempfile.TemporaryDirectory(); self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        manifest = {'target':'deck', 'profile':profile, 'source_commit_claimed': 'a'*40, 'duration_seconds': 5,
                    'artifacts': [{'sha256': 'b'*64, 'size': 123}]}
        result = deck_run.execute(manifest, root/'image', root, backend, interrupt)
        self.assertEqual(json.loads((root/'result.json').read_text()), result)
        return result

    def test_return_profile_accepts_no_native_service_only_for_scoped_outcome(self):
        observation={'returned':True,'boot_id':'new','native_seen':False,'source_matches':False,'native_ssh_attempts':0}
        fake=Fake(observation=observation)
        result=self.run_case(fake,profile='deck-observe-return')
        self.assertEqual(result['status'],'pass')
        self.assertEqual(result['acceptance_scope'],'return-restoration-only')
        self.assertEqual(fake.observed_seconds,5)
        self.assertTrue(result['return_restoration_verified'])
        self.assertEqual(set(result['evidence'].values()),{'unproved'})
        strict=self.run_case(Fake(observation=observation))
        self.assertEqual(strict['status'],'fail')
        self.assertTrue(strict['safe_to_release'])
    def test_return_profile_never_upgrades_guest_failure_to_full_boot_pass(self):
        observation={'returned':True,'boot_id':'new','native_seen':True,'native_source':'a'*40,'source_matches':True,'native_failures':['kernel fault']}
        result=self.run_case(Fake(observation=observation),profile='deck-observe-return')
        self.assertEqual(result['status'],'pass')
        self.assertEqual(result['evidence']['native_ssh'],'observed')
        self.assertEqual(result['evidence']['apps'],'unproved')
        self.assertEqual(result['native_failure_markers'],['kernel fault'])
        self.assertEqual(result['evidence']['full_boot_acceptance'],'unproved')
        self.assertEqual(result['acceptance_scope'],'return-restoration-only')
    def test_return_profile_timeout_restore_failure_and_disconnect_keep_failure(self):
        for fake in (Fake(fail='restore'),Fake(fail='lost-stage'),Fake(observation={'returned':False,'old_linux_responsive':False})):
            result=self.run_case(fake,profile='deck-observe-return')
            self.assertEqual(result['status'],'fail')
            self.assertFalse(result['safe_to_release'])
        result=self.run_case(Fake(observation={'returned':True,'boot_id':'old','native_seen':False,'source_matches':False}),profile='deck-observe-return')
        self.assertEqual(result['status'],'fail')
        self.assertTrue(result['safe_to_release'])
        self.assertFalse(result['return_restoration_verified'])
    def test_return_profile_still_restores_on_interruption(self):
        fake=Fake(observation={'returned':True,'boot_id':'new','native_seen':False,'source_matches':False})
        values=iter([False,False,True])
        result=self.run_case(fake,lambda:next(values,True),profile='deck-observe-return')
        self.assertEqual(result['status'],'fail');self.assertTrue(result['safe_to_release'])
        self.assertEqual(fake.calls[-1],'restore')
    def test_observer_skips_native_ssh_and_uses_explicit_budget(self):
        with tempfile.TemporaryDirectory() as tmp:
            calls=[]
            now=[0.0]
            new='bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb'
            def run(command,**kwargs):
                calls.append(command)
                now[0]+=0.1
                if command[-1].startswith('hostname;'):
                    return subprocess.CompletedProcess(command, 0, new+'\n', 'hostname: command not found\n')
                return subprocess.CompletedProcess(command,0,'steamdeck\n'+new+'\n','')
            with patch.object(deck_run.subprocess,'run',side_effect=run),patch.object(deck_run.time,'monotonic',side_effect=lambda:now[0]),patch.object(deck_run.time,'sleep',side_effect=lambda seconds:now.__setitem__(0,now[0]+seconds)):
                result=deck_run.Backend(Path(tmp),native_probe=False).observe('old','a'*40,3,lambda:False)
            self.assertEqual(len(calls),1)
            self.assertEqual(calls[0][:-1],deck_run.STEAMOS)
            self.assertEqual(result['native_ssh_attempts'],0)
            self.assertTrue(result['returned'])

    def test_observational_probe_timeout_is_capped_to_remaining_budget(self):
        with tempfile.TemporaryDirectory() as tmp:
            now=[0.0];calls=[]
            def run(command,**kwargs):
                calls.append(kwargs['timeout']);now[0]+=kwargs['timeout']
                raise subprocess.TimeoutExpired(command,kwargs['timeout'])
            with patch.object(deck_run.time,'monotonic',side_effect=lambda:now[0]),patch.object(deck_run.time,'sleep'),patch.object(deck_run.subprocess,'run',side_effect=run):
                result=deck_run.Backend(Path(tmp),native_probe=False).observe('old','a'*40,3,lambda:False)
            self.assertEqual(calls,[3]);self.assertFalse(result['returned'])
            self.assertEqual(result['native_ssh_attempts'],0)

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
