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
        if name == 'baseline': return {'boot_id': 'old', 'efibootmgr': 'BootCurrent: 0000\nBootOrder: 0000\nBootD030* existing\n'}
        if name == 'stage': return {'efi_entry': config['entry']}
        if name == 'restore': return {'restored': True}
    def reboot(self): self.calls.append('reboot'); return {'exit_code': 0}
    def observe(self, *args, steamos_entry=None):
        self.calls.append('observe'); self.observed_seconds=args[2]; self.steamos_entry=steamos_entry; return self.observation


class PowerOffFake(Fake):
    """Native seen, then the machine stays off; after the plug cycle it returns (or, with `resets`, it came back by
    itself, as a reset fallback would)."""
    def __init__(self, resets=False, cycle_ok=True):
        super().__init__(observation={'returned': resets, 'boot_id': 'new' if resets else None, 'native_seen': True,
                                      'native_source': 'a'*40, 'source_matches': True})
        self.cycle_ok = cycle_ok; self.observations = 0
    def power_cycle(self):
        self.calls.append('power_cycle'); return {'ok': self.cycle_ok, 'steps': []}
    def observe(self, *args, steamos_entry=None):
        self.observations += 1
        if self.observations == 1: return super().observe(*args, steamos_entry=steamos_entry)
        self.calls.append('observe'); return {'returned': True, 'boot_id': 'new', 'native_seen': False}


class DeckRunTests(unittest.TestCase):
    def test_power_off_profile_holds_off_cycles_the_plug_then_restores(self):
        fake = PowerOffFake()
        result = self.run_case(fake, profile='deck-power-off')
        self.assertEqual(result['status'], 'pass')
        self.assertEqual(result['evidence']['power_off'], 'held off until the plug cycle')
        self.assertEqual(fake.calls[-4:], ['observe', 'power_cycle', 'observe', 'restore'])
        self.assertTrue(result['return_restoration_verified'])
    def test_power_off_profile_fails_a_reset_and_a_failed_cycle_but_restores(self):
        for fake, cycled in ((PowerOffFake(resets=True), False), (PowerOffFake(cycle_ok=False), True)):
            result = self.run_case(fake, profile='deck-power-off')
            self.assertEqual(result['status'], 'fail')
            self.assertEqual('power_cycle' in fake.calls, cycled)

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

    def test_run_tells_the_observer_which_entry_is_steamos(self):
        fake = Fake(); self.run_case(fake)
        self.assertEqual(fake.steamos_entry, '0000')

    def armed_observe(self, log, steamos_entry='0000', source='a'*40):
        with tempfile.TemporaryDirectory() as tmp:
            now=[0.0]; commands=[]; new='bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb'
            def run(command, **kwargs):
                commands.append(command); now[0]+=1
                if command[-1] == 'busybox reboot -f': raise subprocess.TimeoutExpired(command, 8)
                if command[:len(deck_run.NATIVE)] == deck_run.NATIVE:
                    if any(c[-1] == 'busybox reboot -f' for c in commands): raise subprocess.TimeoutExpired(command, 8)
                    return subprocess.CompletedProcess(command, 0, ('DROSS_NONCE_339\n{"source_sha": "'+'c'*40+'"}\n'+log).encode(), b'')
                if any(c[-1] == 'busybox reboot -f' for c in commands):
                    return subprocess.CompletedProcess(command, 0, 'steamdeck\n'+new+'\n', '')
                return subprocess.CompletedProcess(command, 255, '', 'refused')
            with patch.object(deck_run.subprocess,'run',side_effect=run),patch.object(deck_run.time,'monotonic',side_effect=lambda:now[0]),patch.object(deck_run.time,'sleep'):
                result = deck_run.Backend(Path(tmp)).observe('old', source, 60, lambda: False, steamos_entry=steamos_entry)
            return result, [c for c in commands if c[-1] == 'busybox reboot -f']

    def test_armed_sd_desktop_is_rebooted_once_back_to_steamos(self):
        result, reboots = self.armed_observe('6,71,1,-;init: boot-return-v1 '+'c'*32+' D032 0000 armed\n')
        self.assertEqual(len(reboots), 1); self.assertTrue(result['returned'])
        self.assertEqual(result['armed_return_reboot'], {'dross_entry': 'D032', 'steamos_entry': '0000', 'native_source': 'c'*40})
        self.assertFalse(result['source_matches'])  # Recovery never turns into a pass for the run's own image.

    def test_unarmed_or_foreign_return_target_is_never_rebooted(self):
        for log, entry in [('init: boot-return-v1 '+'c'*32+' D032 0001 armed\n', '0000'),
                           ('init: boot-return-v1 '+'c'*32+' D032 0000 refused\n', '0000'),
                           ('init: nothing about returning\n', '0000'),
                           ('init: boot-return-v1 '+'c'*32+' D032 0000 armed\n', None)]:
            result, reboots = self.armed_observe(log, steamos_entry=entry)
            self.assertEqual(reboots, []); self.assertIsNone(result['armed_return_reboot'])

    def test_own_image_is_never_rebooted_even_if_armed(self):
        result, reboots = self.armed_observe('init: boot-return-v1 '+'c'*32+' D032 0000 armed\n', source='c'*40)
        self.assertEqual(reboots, [])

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
