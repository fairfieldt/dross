"""CPU-only service tests: fake children and local pipes, no TCP or hardware."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('wifi_service', Path(__file__).with_name('wifi-test-server.py'))
service = importlib.util.module_from_spec(spec)
spec.loader.exec_module(service)


class FakeChild:
    def __init__(self, live=False, stdout=b'', stderr=b'', ignore_interrupt=False):
        self.pid, self.returncode, self.signals = 12345, None, []
        self.ignore_interrupt = ignore_interrupt
        self.done = threading.Event()
        self.guard = threading.Lock()
        out_read, out_write = os.pipe()
        err_read, err_write = os.pipe()
        self.stdout, self.stderr = os.fdopen(out_read, 'rb', buffering=0), os.fdopen(err_read, 'rb', buffering=0)
        self.writers = [out_write, err_write]
        if not live:
            def produce():
                try:
                    for fd, data in [(out_write, stdout), (err_write, stderr)]:
                        while data:
                            data = data[os.write(fd, data):]
                except OSError:
                    pass
                self.finish(0)
            threading.Thread(target=produce, daemon=True).start()

    def finish(self, code):
        with self.guard:
            if self.returncode is None:
                self.returncode = code
            for fd in self.writers:
                os.close(fd)
            self.writers.clear()
            self.done.set()

    def poll(self):
        return self.returncode

    def send_signal(self, number):
        self.signals.append(number)
        if not self.ignore_interrupt or number == signal.SIGKILL:
            self.finish(-number)

    def kill(self):
        self.send_signal(signal.SIGKILL)

    def wait(self, timeout):
        if not self.done.wait(timeout):
            raise subprocess.TimeoutExpired('fake-child', timeout)
        return self.returncode


class ProofServiceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.client = self.root / 'frozen.py'
        self.original = b'not executed: this is a fake child fixture\n'
        self.client.write_bytes(self.original)
        self.expected = hashlib.sha256(self.original).hexdigest()
        self.calls, self.children = [], []
        self.behavior = {}
        self.proofs = self.manager()

    def tearDown(self):
        self.proofs.close()
        self.temporary.cleanup()

    def spawn(self, command, **kwargs):
        self.calls.append((command, kwargs))
        if self.behavior.get('spawn_error'):
            raise OSError('fake spawn failure')
        report = Path(command[3])
        if self.behavior.get('oversized_report'):
            report.write_bytes(b'x' * (service.REPORT_LIMIT + 1))
        else:
            report.write_text(json.dumps({'passed': True}))
        child = FakeChild(**{key: value for key, value in self.behavior.items()
                            if key in ('live', 'stdout', 'stderr', 'ignore_interrupt')})
        self.children.append(child)
        return child

    def manager(self, timeout=service.TIMEOUT):
        return service.Proofs(self.root / 'jobs', self.client, self.expected, self.spawn, timeout)

    def final(self, key, timeout=3):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            code, result = self.proofs.status(key, result=True)
            if code != 202:
                return result
            time.sleep(0.005)
        self.fail('fake child did not finish')

    def test_only_empty_run_starts_no_get_or_startup_probe(self):
        for path in ['/healthz', '/status', '/result']:
            self.assertEqual(service.route(self.proofs, 'GET', path)[0], 200)
        for method, path, length, origin in [
            ('GET', '/run', 0, None), ('POST', '/run?host=elsewhere', 0, None),
            ('POST', '/run', 1, None), ('POST', '/run', 0, 'http://elsewhere'),
            ('POST', '/shutdown', 0, None), ('GET', '/result?job=../../etc', 0, None),
            ('POST', 'http://elsewhere/run', 0, None),
        ]:
            self.assertIn(service.route(self.proofs, method, path, length, origin)[0], (400, 404))
        self.assertEqual(self.calls, [])
        code, status = service.route(self.proofs, 'POST', '/run')
        self.assertEqual(code, 202)
        self.assertEqual(self.final(status['job'])['state'], 'passed')
        self.assertEqual(len(self.calls), 1)

    def test_concurrent_posts_start_exactly_one_and_return_busy(self):
        self.behavior['live'] = True
        results = []
        threads = [threading.Thread(target=lambda: results.append(self.proofs.start()[0])) for _ in range(8)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(sorted(results), [202] + [409] * 7)
        self.assertEqual(len(self.calls), 1)

    def test_fixed_command_executes_the_per_job_validated_snapshot(self):
        code, status = self.proofs.start()
        self.assertEqual(code, 202)
        command, kwargs = self.calls[0]
        directory = self.root / 'jobs' / status['job']
        copy = directory / 'pm-echo-client.py'
        self.assertEqual(command, [sys.executable, str(copy), '192.168.0.94', str(directory / 'report.json')])
        self.assertEqual(copy.read_bytes(), self.original)
        self.assertEqual(copy.stat().st_mode & 0o777, 0o400)
        self.assertEqual(kwargs['cwd'], directory)
        self.assertEqual(kwargs['pass_fds'], (self.proofs.lease,))
        self.assertTrue(kwargs['start_new_session'])
        self.client.write_bytes(b'changed global client')
        self.assertEqual(copy.read_bytes(), self.original)
        self.assertEqual(self.final(status['job'])['client_sha256'], self.expected)
        self.assertEqual(self.proofs.start()[0], 503)
        self.assertEqual(len(self.calls), 1)

    def test_finite_timeout_interrupts_then_kills_no_automatic_rerun(self):
        self.proofs.close()
        self.behavior.update(live=True, ignore_interrupt=True)
        self.proofs = self.manager(timeout=0.02)
        with mock.patch.object(service, 'STOP_GRACE', 0.01):
            code, status = self.proofs.start()
            result = self.final(status['job'])
        self.assertEqual(code, 202)
        self.assertEqual(result['state'], 'timed_out')
        self.assertFalse(result['passed'])
        self.assertEqual(self.children[0].signals, [signal.SIGINT, signal.SIGKILL])
        self.assertEqual(service.TIMEOUT, 550)
        time.sleep(0.02)
        self.assertEqual(len(self.calls), 1)

    def test_spawn_failure_persists_without_retry(self):
        self.behavior['spawn_error'] = True
        code, status = self.proofs.start()
        self.assertEqual(code, 500)
        self.assertEqual(status['state'], 'failed')
        self.assertIn('fake spawn failure', self.proofs.status(status['job'])[1]['error'])
        self.proofs.health()
        self.proofs.status(result=True)
        time.sleep(0.02)
        self.assertEqual(len(self.calls), 1)

    def test_shutdown_stops_only_owned_child(self):
        self.behavior['live'] = True
        code, status = self.proofs.start()
        self.assertEqual(code, 202)
        self.proofs.close()
        self.assertIsNotNone(self.children[0].poll())
        self.assertEqual(self.children[0].signals, [signal.SIGINT])
        self.assertEqual(self.proofs.status(status['job'])[1]['state'], 'stopped')
        self.assertEqual(self.proofs.start()[0], 503)
        self.assertEqual(len(self.calls), 1)

    def test_bounded_stream_logs_and_oversized_report_discard(self):
        self.behavior.update(stdout=b'a' * (service.LOG_LIMIT + 123),
                             stderr=b'b' * (service.LOG_LIMIT + 456), oversized_report=True)
        _, status = self.proofs.start()
        result = self.final(status['job'])
        self.assertEqual(result['state'], 'failed')
        self.assertIsNone(result['report'])
        self.assertIn('size limit', result['error'])
        directory = self.root / 'jobs' / status['job']
        self.assertFalse((directory / 'report.json').exists())
        for name, excess in [('stdout', 123), ('stderr', 456)]:
            self.assertTrue(result[name + '_truncated'])
            self.assertEqual(result[name + '_bytes'], service.LOG_LIMIT + excess)
            self.assertEqual((directory / (name + '.log')).stat().st_size, service.LOG_LIMIT)

    def test_history_is_bounded_and_restart_never_replays(self):
        ids = []
        for _ in range(service.HISTORY_LIMIT + 1):
            _, status = self.proofs.start()
            ids.append(status['job'])
            self.final(status['job'])
        self.assertEqual(self.proofs.status(ids[0])[0], 404)
        self.assertEqual(len(self.proofs.jobs), service.HISTORY_LIMIT)
        self.proofs.close()
        self.proofs = self.manager()
        self.proofs.health()
        self.proofs.status()
        self.assertEqual(len(self.calls), service.HISTORY_LIMIT + 1)

    def test_corrupt_and_interrupted_history_do_not_start_a_child(self):
        self.proofs.close()
        output = self.root / 'jobs'
        for key, status in [('a' * 32, []), ('b' * 32, {'service': service.SERVICE,
                'job': 'b' * 32, 'state': 'running', 'passed': False, 'started_at': 1})]:
            directory = output / key
            directory.mkdir()
            (directory / 'status.json').write_text(json.dumps(status))
        self.proofs = self.manager()
        status = self.proofs.status('b' * 32)[1]
        self.assertEqual(status['state'], 'interrupted')
        self.assertFalse(status['passed'])
        self.assertEqual(self.calls, [])

    def test_second_server_lease_fails_without_spawning(self):
        with self.assertRaises(BlockingIOError):
            self.manager()
        self.assertEqual(self.calls, [])


if __name__ == '__main__':
    unittest.main()
