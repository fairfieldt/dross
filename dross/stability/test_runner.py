"""Failure reporting is part of the validation contract."""
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import socket
import threading
import json
import hashlib
from unittest.mock import patch
import unittest
from hardware import baseline_inputs, guest_failed

spec = importlib.util.spec_from_file_location('runner', Path(__file__).with_name('run.py'))
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class RunnerTests(unittest.TestCase):
    def native_baseline(self, root):
        samples = [dict(epoch=i, physical_free=1 << 30, stack_tables=4096,
                        heap_committed=4096, heap_used=2048) for i in range(13)]
        steps = [dict(name=f'native-{kind}-smp{cpus}', status='pass')
                 for kind in ['normal', 'audit-test', 'soak'] for cpus in [1, 4]]
        artifacts = []
        for name, data in [('target/qemu.log', b'posixtest: 29 passed, 0 failed\ndyntest: dyntest passed\n'),
                           ('target/esp/modules/unixd', b'native Unix server')]:
            path = root/'native-soak-smp4/artifacts'/name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            artifacts.append(dict(path=name, sha256=hashlib.sha256(data).hexdigest()))
        steps[-1].update(artifacts=artifacts, memory=samples)
        steps.append(dict(name='native-soak-log-reader-smp4', status='pass'))
        (root/'source.tar.gz').write_bytes(b'archived source')
        report = dict(status='pass', suite='qemu', steps=steps,
                      source_sha256=hashlib.sha256(b'archived source').hexdigest())
        (root/'result.json').write_text(json.dumps(report))
        return report

    def test_hardware_accepts_complete_native_qemu_cohort_and_derives_posix_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.native_baseline(root)
            report, count = baseline_inputs(root)
            self.assertEqual(report['suite'], 'qemu')
            self.assertEqual(count, 29)

    def test_hardware_rejects_stale_or_changed_server_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report = self.native_baseline(root)
            server = root/'native-soak-smp4/artifacts/target/esp/modules/unixd'
            server.write_bytes(b'different server')
            with self.assertRaisesRegex(ValueError, 'artifact hash mismatch'):
                baseline_inputs(root)
            report['steps'][-2]['artifacts'].pop()
            (root/'result.json').write_text(json.dumps(report))
            with self.assertRaisesRegex(ValueError, 'missing target/esp/modules/unixd'):
                baseline_inputs(root)

    def test_hardware_requires_every_native_cpu_and_audit_configuration(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report = self.native_baseline(root)
            report['steps'].pop(0)
            (root/'result.json').write_text(json.dumps(report))
            with self.assertRaisesRegex(ValueError, 'normal, audit and soak'):
                baseline_inputs(root)

    def test_diagnostic_failure_still_terminates_guest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root/'target').mkdir(); (root/'target/monitor.sock').touch()
            with patch.object(runner,'capture',side_effect=OSError('diagnostic disk full')):
                result = runner.execute([sys.executable,'-c','import time; time.sleep(60)'],
                                        root,os.environ.copy(),root/'log',.1)
            self.assertEqual(result['status'],'timeout')
            self.assertIn('diagnostic disk full',(root/'log').read_text())
            result = subprocess.run([sys.executable,str(Path(__file__).with_name('watch.py')),
                '--seconds','.1','--monitor',str(root/'missing.sock'),'--out',str(root/'absent/hang.json'),
                '--',sys.executable,'-c','import time; time.sleep(60)'],capture_output=True,text=True,timeout=5)
            self.assertEqual(result.returncode,124)
            self.assertIn('diagnostic capture failed',result.stderr)

    def test_expected_unwind_is_not_a_hardware_failure(self):
        self.assertFalse(guest_failed("posixtest: thread 'main' (360) panicked at src/main.rs:280:46:\n"
                                     'posixtest: expected panic\nposixtest: ok   unwinding\n'
                                     'posixtest: 28 passed, 0 failed\n'))
        for failure in ['selftest: panic: assertion failed', 'panic on cpu 2: deadlock',
                        'init: checks FAILED', 'posixtest: FAIL unwinding']:
            self.assertTrue(guest_failed(failure), failure)

    def test_staging_rejects_failed_or_incomplete_cohort(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for status in ['running', 'fail']:
                (root/'result.json').write_text(json.dumps({'status':status,'suite':'full'}))
                result = subprocess.run([sys.executable, str(Path(__file__).with_name('stage-hardware.py')),
                    '--baseline',str(root),'--machine','indite','--receiver-ip','100.121.199.1',
                    '--receiver-mac','24:6e:96:37:bf:40','--port','6678','--duration-ms','30000',
                    '--out',str(root/'image')],capture_output=True,text=True)
                self.assertEqual(result.returncode,2)
                self.assertIn('baseline suite must have completed successfully',result.stderr)
                self.assertFalse((root/'image').exists())

    def test_timeout_kills_descendants_and_preserves_log(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            child = root / 'child.pid'
            script = ('import subprocess,sys,time; from pathlib import Path; '
                      'p=subprocess.Popen([sys.executable,"-c","import time; time.sleep(60)"]); '
                      f'Path({str(child)!r}).write_text(str(p.pid)); '
                      'print("last operation",flush=True); time.sleep(60)')
            result = runner.execute([sys.executable, '-c', script], root, os.environ.copy(), root / 'log', 1)
            self.assertEqual(result['status'], 'timeout')
            self.assertIn('last operation', (root / 'log').read_text())
            # A dead child may briefly remain as a zombie until the OS reaps it.
            state = subprocess.run(['ps', '-o', 'stat=', '-p', child.read_text()], capture_output=True, text=True).stdout.strip()
            self.assertTrue(not state or state.startswith('Z'), state)

    def test_zero_exit_without_guest_evidence_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'output.log').write_text('qemu: boot ok\n')
            result = {'status': 'pass'}
            runner.check_required('native-audit-test-smp1', root, result)
            self.assertEqual(result['status'], 'fail')
            self.assertIn('Missing required evidence', result['error'])

    def test_missing_executable_is_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            result = runner.execute([str(root / 'absent')], root, os.environ.copy(), root / 'log', 1)
            self.assertEqual(result['status'], 'error')
            self.assertTrue((root / 'log').read_text())

    def test_complete_guest_evidence_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'output.log').write_text(
                'qemu: boot ok\n'
                'ipc: owner-funded waiter allocation failures and wait-history footprints passed\n'
                'selftest: ok   recovery: 32 quota, peer-close, timeout and mapping retries reclaim backing\n'
                'selftest: ok   recovery: 8 failed launches preserve bootstrap and successful children reclaim account\n'
                'selftest: ok   recovery: 4 exhausted IPC admission cycles preserve ownership and recover\n'
                'recovery: all 4 page-table allocation failures roll back and retry\n'
                'memory: stack table reclamation preserves neighbors and retries all 5 allocation failures\n'
                'recovery: event subscribe preparation and rearm failures retry without publication\n'
                'recovery: all 4 partial ELF preparation failures reclaim account and retry\n'
                'recovery: all 4 partial thread failures reclaim account and scheduler count\n'
                'race: controlled close/send schedules preserve attachment ownership\n'
                'race: controlled event-rearm schedules deliver exactly once\n'
                'race: controlled exit/wait schedules retain exit status\n')
            result = {'status': 'pass'}
            runner.check_required('native-audit-test-smp1', root, result)
            self.assertEqual(result['status'], 'pass')

    def test_snapshot_includes_untracked_source_and_excludes_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / 'repo'
            root.mkdir()
            subprocess.run(['git', 'init', '-q', str(root)], check=True)
            (root / 'new.rs').write_text('source')
            (root / 'results').mkdir()
            (root / 'results/old.log').write_text('old evidence')
            (root / 'target').mkdir()
            (root / 'target/stale').write_text('stale binary')
            self.assertEqual(runner.source_files(root), ['new.rs'])

    def test_full_plan_contains_both_cpu_counts_and_audit_builds(self):
        names = [step[0] for step in runner.plan('full')]
        for cpus in [1, 4]:
            for kind in ['native-normal', 'native-audit-test', 'native-soak', 'unix', 'desktop']:
                self.assertIn(f'{kind}-smp{cpus}', names)

    def test_physical_and_table_memory_must_both_return_to_baseline(self):
        samples = [dict(epoch=i, physical_free=1 << 30, stack_tables=4096,
                        heap_committed=4096, heap_used=2048) for i in range(13)]
        self.assertIsNone(runner.check_memory(samples))
        samples[-1]['physical_free'] -= 4096
        samples[-1]['stack_tables'] += 4096
        self.assertEqual(runner.check_memory(samples), 'Physical memory did not return to baseline')
        samples[-1]['physical_free'] += 4096
        self.assertEqual(runner.check_memory(samples), 'Stack table frames did not return to baseline')

    def test_heap_segment_moving_to_free_memory_is_exact_not_a_leak(self):
        # The flake seen on voyage: a 4 MiB segment and its three table frames returned between epochs.
        samples = [dict(epoch=i, physical_free=1725063168, stack_tables=20480,
                        heap_committed=8388608 + 12288, heap_used=1376768) for i in range(13)]
        for sample in samples[5:]:
            sample['physical_free'] += 4194304 + 12288
            sample['heap_committed'] -= 4194304 + 12288
        self.assertIsNone(runner.check_memory(samples))
        # A frame leaked elsewhere at the same time is still caught.
        samples[-1]['physical_free'] -= 4096
        self.assertEqual(runner.check_memory(samples), 'Physical memory did not return to baseline')

    def test_heap_growth_and_missing_samples_fail(self):
        samples = [dict(epoch=i, physical_free=1 << 30, stack_tables=4096,
                        heap_committed=4096, heap_used=2048) for i in range(13)]
        self.assertIsNotNone(runner.check_memory(samples[:-1]))
        samples[-1]['heap_used'] += 16
        self.assertEqual(runner.check_memory(samples), 'Kernel heap changed after warmup')

    def test_timed_soak_requires_contiguous_exact_samples(self):
        samples = [dict(epoch=i, physical_free=1 << 30, stack_tables=4096,
                        heap_committed=4096, heap_used=2048) for i in range(50)]
        self.assertIsNone(runner.check_memory(samples, epochs=None))
        self.assertIsNotNone(runner.check_memory(samples[:1], epochs=None))
        del samples[4]
        self.assertIsNotNone(runner.check_memory(samples, epochs=None))

    def test_active_log_soak_rejects_short_or_missing_timed_completion(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            samples = ''.join(f'stability: sample epoch={i} physical_free=1000 heap_committed=4096 heap_used=2048 stack_tables=4096\n' for i in range(3))
            for completion in ['', 'timed churn passed epochs=2 measured_workers=64 elapsed_ms=100 requested_ms=100\n']:
                (root/'output.log').write_text(samples+completion)
                result = dict(status='pass')
                runner.check_required('native-soak-log-reader-smp4', root, result)
                self.assertEqual(result['status'], 'fail')
                self.assertIn('timed churn completion', result['error'])

    def test_active_log_soak_requires_reader_liveness(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = ''.join(f'stability: sample epoch={i} physical_free=1000 heap_committed=4096 heap_used=2048 stack_tables=4096\n' for i in range(3))
            output += 'timed churn passed epochs=2 measured_workers=64 elapsed_ms=30000 requested_ms=30000\n'
            (root/'output.log').write_text(output)
            result = dict(status='pass')
            runner.check_required('native-soak-log-reader-smp4', root, result)
            self.assertEqual(result['status'], 'fail')
            self.assertIn('did not remain active', result['error'])

    def test_watchdog_captures_monitor_before_termination(self):
        with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
            root = Path(tmp)
            monitor = root / 'm.sock'
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(str(monitor)); server.listen(1)
                commands = []
                def serve():
                    connection, _ = server.accept()
                    with connection:
                        while block := connection.recv(4096):
                            commands.append(block.decode().strip())
                            connection.sendall(b'CPU #0 halted RIP=1234\n(qemu) ')
                worker = threading.Thread(target=serve)
                worker.start()
                result = subprocess.run([sys.executable, str(Path(__file__).with_name('watch.py')),
                    '--seconds', '.2', '--monitor', str(monitor), '--out', str(root/'hang.json'),
                    '--', sys.executable, '-c', 'import time; time.sleep(60)'], timeout=10)
                worker.join(timeout=2)
            self.assertEqual(result.returncode, 124)
            self.assertEqual(commands[0], 'stop')
            self.assertIn('info registers -a', commands)
            self.assertIn('RIP=1234', (root/'hang.json').read_text())


if __name__ == '__main__':
    unittest.main()
