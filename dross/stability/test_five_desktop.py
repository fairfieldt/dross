import json
import argparse
import io
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import five_desktop as desktop
import five_run

GOOD = {'warm_reset': True, 'board_identity_verified': True, 'stock_uboot_prompt': True}
SOURCE = 'a'*40
STARTUP = '\n'.join(['DROSS_SOURCE_SHA='+SOURCE, 'unix-netd: netd: DHCP bound 192.168.0.71/24 from 192.168.0.1',
                     *desktop.READY_REQUIRED])+'\n'
ENDED = 'powerd: powerd: Restart requested\n'+'\n'.join(desktop.CLEANUP_REQUIRED)+'\n'


class Clock:
    def __init__(self): self.value = 0
    def __call__(self): return self.value


class Fake:
    def __init__(self, out, clock, mode='stop'):
        self.out = out; self.clock = clock; self.mode = mode; self.calls = []; self.writes = []
        self.ready = None; self.drains = 0
    def baseline(self): self.calls.append('baseline'); return GOOD
    def recover(self):
        self.calls.append('recover')
        if self.mode == 'recovery-fail': raise RuntimeError('JTAG failed')
        return GOOD
    def run(self, session):
        self.calls.append('run')
        if self.mode == 'boot-fail': raise TimeoutError('boot marker timeout')
        (self.out/'uart.log').write_text(STARTUP)
        desktop.save(self.out/'loaded-ram.json', {
            label: {'address': address, 'bytes': 1, 'sha256': ('b' if self.mode == 'ram-mismatch' else 'a')*64}
            for label, address in [('Image', 0x84000000), ('initrd', 0x90000000)]})
        output = STARTUP.encode()
        output += session(self)  # Match run-unmatched's typed_session return contract.
    def drain(self, seconds):
        self.clock.value += 31; self.drains += 1
        ready = self.out/'READY.json'
        if ready.exists():
            current = ready.read_bytes()
            if self.ready is None: self.ready = current
            else: assert current == self.ready, 'READY receipt was rewritten'
        result = json.loads((self.out/'result.json').read_text())
        if result['phase'] == 'ready':
            assert result['status'] == 'running' and not result['safe_to_release']
            assert not result['hardware_verified']
            if self.mode in ('stop', 'missing-cleanup', 'recovery-fail'): (self.out/'STOP').touch()
            if self.mode == 'panic':
                with (self.out/'uart.log').open('a') as stream: stream.write('kernel fault\n')
    def write(self, data): self.writes.append(data)
    def end(self, out):
        # A shell's reboot over SSH (request_end): powerd ends the session.
        self.writes.append('reboot')
        with (self.out/'uart.log').open('a') as stream:
            stream.write('powerd: powerd: Restart requested\n'+desktop.END_DONE+'\n' if self.mode == 'missing-cleanup' else ENDED)
    def until(self, marker, seconds):
        assert marker == desktop.END_DONE.encode() and seconds == 120


class DesktopTests(unittest.TestCase):
    def execute(self, mode='stop', seconds=1000):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp); clock = Clock(); fake = Fake(out, clock, mode); checks = []
            manifest = {'target': 'five', 'profile': 'five-desktop', 'source_commit_claimed': SOURCE,
                        'duration_seconds': seconds, 'artifacts': [{'size': 1, 'sha256': 'a'*64}]*2}
            def lease(out):
                checks.append(clock())
                return mode == 'yield' and len(checks) >= 3
            with patch.object(desktop, 'request_end', fake.end):
                result = desktop.execute(manifest, out, fake, lambda: (out/'STOP').exists(), lease, clock)
            receipt = json.loads((out/'READY.json').read_text()) if (out/'READY.json').exists() else None
            return result, receipt, fake, checks
    def test_stop_has_fixed_ready_receipt_then_full_stop_and_restoration(self):
        result, ready, fake, _ = self.execute()
        self.assertEqual(fake.calls, ['baseline', 'run', 'recover'])
        self.assertEqual(fake.writes, ['reboot'])
        self.assertEqual(result['status'], 'pass'); self.assertTrue(result['safe_to_release'])
        self.assertTrue(result['normal_teardown_verified']); self.assertTrue(result['restoration_verified'])
        self.assertEqual(result['stop_reason'], 'explicit-stop')
        self.assertEqual(ready['receipt'], 'READY'); self.assertFalse(ready['final_acceptance'])
        self.assertEqual(ready['status'], 'running'); self.assertFalse(ready['safe_to_release'])
        self.assertGreaterEqual(result['heartbeat_unix'], ready['heartbeat_unix'])
    def test_lifetime_and_yield_take_bounded_normal_stop(self):
        for mode, seconds, status, reason in [('deadline', 60, 'pass', 'lifetime'), ('yield', 1000, 'fail', 'yield-requested')]:
            with self.subTest(mode=mode):
                result, ready, fake, checks = self.execute(mode, seconds)
                self.assertIsNotNone(ready); self.assertEqual(result['status'], status)
                self.assertEqual(result['stop_reason'], reason); self.assertEqual(fake.writes, ['reboot'])
                self.assertTrue(result['safe_to_release']); self.assertGreaterEqual(len(checks), 3)
    def test_workload_failure_is_not_erased_by_clean_teardown(self):
        result, ready, fake, _ = self.execute('panic')
        self.assertIsNotNone(ready); self.assertEqual(result['status'], 'fail')
        self.assertTrue(result['safe_to_release']); self.assertIn('kernel fault', result['error'])
        self.assertEqual(fake.writes, ['reboot'])
    def test_missing_teardown_retains_custody_despite_stock_uboot_recovery(self):
        result, ready, fake, _ = self.execute('missing-cleanup')
        self.assertIsNotNone(ready); self.assertTrue(result['restoration_verified'])
        self.assertFalse(result['safe_to_release']); self.assertEqual(result['status'], 'fail')
        self.assertEqual(fake.calls[-1], 'recover'); self.assertTrue(result['teardown_problems'])
    def test_failed_restoration_retains_custody_after_clean_native_stop(self):
        result, _, _, _ = self.execute('recovery-fail')
        self.assertTrue(result['normal_teardown_verified']); self.assertFalse(result['safe_to_release'])
        self.assertEqual(result['status'], 'fail'); self.assertIn('JTAG failed', result['recovery_error'])
    def test_boot_failure_retains_custody_and_never_writes_ready(self):
        result, ready, fake, _ = self.execute('boot-fail')
        self.assertIsNone(ready); self.assertFalse(result['safe_to_release'])
        self.assertTrue(result['restoration_verified']); self.assertEqual(fake.calls[-1], 'recover')
    def test_ram_hash_mismatch_never_writes_ready(self):
        result, ready, fake, _ = self.execute('ram-mismatch')
        self.assertIsNone(ready); self.assertEqual(result['status'], 'fail')
        self.assertIn('SHA-256 receipt mismatch', result['error']); self.assertEqual(fake.writes, ['reboot'])
    def test_normal_profile_has_fixed_checks_and_bounded_lifetime(self):
        manifest = {'target': 'five', 'profile': 'five-desktop', 'duration_seconds': desktop.MAX_SECONDS}
        desktop.validate(manifest)
        for changes in ({'duration_seconds': desktop.MAX_SECONDS+1}, {'duration_seconds': True},
                        {'options': {'type': ['echo x=>x']}}, {'options': {'failures': []}}):
            with self.assertRaises(ValueError): desktop.validate({**manifest, **changes})
    def test_normal_bundle_rejects_test_or_missing_production_modules(self):
        def bundle(names):
            data = bytearray(4096+4096*len(names)); data[:8] = b'DROSSRV1'
            struct.pack_into('<Q', data, 8, len(names))
            for i, name in enumerate(names):
                at = 16+i*80; data[at:at+len(name)] = name.encode()
                struct.pack_into('<QQ', data, at+64, (i+1)*4096, 1)
            return data
        modules = desktop.normal_bundle(bundle(sorted(desktop.FULL_MODULES)))
        self.assertEqual(set(modules), desktop.FULL_MODULES)
        for names in (desktop.FULL_MODULES|{'seat-test'}, desktop.FULL_MODULES|{'entropy.seed'}, desktop.FULL_MODULES-{'oscar-launcher'}):
            with self.assertRaises(ValueError): desktop.normal_bundle(bundle(sorted(names)))
    def test_verified_fetch_receipt_requires_success_and_restores_shared_fetch(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp); original = lambda *args: None
            class Runner:
                netboot = type('N', (), {'fetch': staticmethod(original), 'ImageServer': object})
                def main(self):
                    self.netboot.fetch(None, None, 'Image', 0x84000000, b'image')
            runner = Runner()
            with patch.object(five_run, 'load_runner', return_value=runner):
                five_run.Backend(out, {'duration_seconds': 600, 'source_commit_claimed': SOURCE}).run(lambda console: None)
            self.assertIs(runner.netboot.fetch, original)
            self.assertEqual(json.loads((out/'loaded-ram.json').read_text())['Image']['bytes'], 5)

    def test_boot_server_shutdown_is_bounded_and_only_kills_its_own_process(self):
        server = object.__new__(five_run.BoundedImageServer); server.log = io.BytesIO()
        class Process:
            def __init__(self): self.stdin = io.BytesIO(); self.calls = []
            def communicate(self, timeout):
                self.calls.append(('communicate', timeout))
                if timeout == 30: raise desktop.subprocess.TimeoutExpired('owned ssh', 30)
                return b'retained server output', None
            def kill(self): self.calls.append(('kill',))
        server.process = Process()
        with self.assertRaisesRegex(TimeoutError, 'did not exit after EOF'): server.close()
        self.assertEqual(server.process.calls, [('communicate', 30), ('kill',), ('communicate', 5)])
        self.assertEqual(server.log.getvalue(), b'retained server output')

    def test_launch_survives_chat_and_stop_is_available_before_child_staging(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); kernel = root/'kernel'; bundle = root/'bundle'
            kernel.write_bytes(b'kernel'); bundle.write_bytes(b'bundle'); out = root/'desktop'
            args = argparse.Namespace(out=out, kernel=str(kernel), bundle=str(bundle), source=SOURCE, seconds=60, ssh_key=None)
            with patch.object(desktop.controller_identity, 'inspect', return_value={'fixture':True}), \
                 patch.object(desktop.subprocess, 'Popen') as process:
                process.return_value.pid = 100
                desktop.start(args)
                self.assertTrue(process.call_args.kwargs['start_new_session'])
                self.assertEqual(process.call_args.kwargs['stdin'], desktop.subprocess.DEVNULL)
                desktop.stop(out)
            self.assertTrue((out/'STOP').exists()); self.assertFalse((out/'run').exists())



class GraphTests(unittest.TestCase):
    def test_missing_fonts_or_refused_power_fail_readiness(self):
        for line in ['unixd: oscar-term: no fonts: pass them to this program as file/NAME',
                     'unixd: reboot by unix-terminal-bridge: power request failed (AccessDenied)']:
            with self.subTest(line=line), tempfile.TemporaryDirectory() as tmp:
                out = Path(tmp); clock = Clock(); fake = Fake(out, clock, 'stop')
                manifest = {'target': 'five', 'profile': 'five-desktop', 'source_commit_claimed': SOURCE,
                            'duration_seconds': 1000, 'artifacts': [{'size': 1, 'sha256': 'a'*64}]*2}
                original = fake.run
                def run(session, line=line):
                    global STARTUP
                    saved = STARTUP; STARTUP = saved+line+'\n'
                    try: original(session)
                    finally: STARTUP = saved
                fake.run = run
                with patch.object(desktop, 'request_end', fake.end):
                    result = desktop.execute(manifest, out, fake, lambda: False, lambda out: False, clock)
                self.assertFalse((out/'READY.json').exists())
                self.assertEqual(result['status'], 'fail')

    def test_a_users_restart_boots_the_image_again_and_stop_ends_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp); clock = Clock(); fake = Fake(out, clock, 'none'); boots = []
            manifest = {'target': 'five', 'profile': 'five-desktop', 'source_commit_claimed': SOURCE,
                        'duration_seconds': 70000, 'artifacts': [{'size': 1, 'sha256': 'a'*64}]*2}
            original = fake.run
            def run(session):
                boots.append(len(boots)+1)
                original(session)
            fake.run = run
            def drain(seconds, fake=fake, boots=boots):
                clock.value += 31
                if (out/'READY.json').exists() and 'Restart requested' not in (out/'uart.log').read_text():
                    with (out/'uart.log').open('a') as stream:
                        if len(boots) == 1: stream.write(ENDED)  # the user's reboot
                        else: (out/'STOP').touch()
            fake.drain = drain
            with patch.object(desktop, 'request_end', fake.end):
                result = desktop.execute(manifest, out, fake, lambda: (out/'STOP').exists(), lambda out: False, clock)
            self.assertEqual(boots, [1, 2])
            self.assertEqual(fake.calls, ['baseline', 'run', 'recover', 'run', 'recover'])
            self.assertEqual(result['stop_reason'], 'explicit-stop'); self.assertEqual(result['status'], 'pass')
            self.assertTrue((out/'boot-1-uart.log').exists()); self.assertTrue((out/'READY-boot-2.json').exists())

    def test_a_users_restart_ends_the_session_without_a_request(self):
        log = 'powerd: powerd: Restart requested\n'+'\n'.join(desktop.CLEANUP_REQUIRED)
        self.assertEqual(desktop.cleanup_problems(log), [])
        self.assertTrue(desktop.cleanup_problems('\n'.join(desktop.CLEANUP_REQUIRED)))


if __name__ == '__main__': unittest.main()
