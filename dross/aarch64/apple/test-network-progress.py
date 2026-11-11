#!/usr/bin/env python3
"""CPU fake-child qualification; no SSH, gpuq, driver build or hardware."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

SOURCE = Path(__file__).with_name('network-progress.py')
spec = importlib.util.spec_from_file_location('network_progress', SOURCE)
progress = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = progress
spec.loader.exec_module(progress)
NONCE = '1a' * 16
PAYLOAD = bytes(progress.FIXTURE_BYTES)
RAW_BINARY = bytes(range(256)) * 512 + f'DROSS_PROGRESS_{NONCE} EXEC\n'.encode() + b'\x00\xff'
FAST = progress.Bounds(original_ns=200_000_000, observation_ns=750_000_000,
                       term_ns=750_000_000, kill_ns=500_000_000)


def header(payload=PAYLOAD, kind='fixture'):
    prefix = f'DROSS_PROGRESS_{NONCE} '
    done = 'FIXTURE_DONE' if kind == 'fixture' else 'KMSG_DONE'
    return (f'{prefix}EXEC\n{prefix}{done}\n'
            f'{prefix}FILE {len(payload)} {hashlib.sha256(payload).hexdigest()}\n'
            f'{prefix}DATA\n').encode()


def ending():
    return f'DROSS_PROGRESS_{NONCE} END\n'.encode()


def write_all(fd, data):
    at = 0
    while at < len(data):
        at += os.write(fd, data[at:])


def fake_child(mode):
    if mode == 'worker':
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        while True:
            signal.pause()
    if mode == 'late':
        time.sleep(.35)
    if mode in ('raw-normal', 'raw-partial'):
        write_all(1, RAW_BINARY if mode == 'raw-normal' else RAW_BINARY[:4096])
        write_all(2, b'raw-stderr\xff\x00')
        if mode == 'raw-partial':
            while True:
                signal.pause()
        return
    if mode == 'descendant':
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        worker = subprocess.Popen([sys.executable, '-B', str(Path(__file__).resolve()),
                                   '--child', 'worker'], start_new_session=True)
        write_all(2, f'DESCENDANT {worker.pid}\n'.encode())
    if mode == 'drain':
        def finish(_sig, _frame):
            write_all(1, PAYLOAD[4096:] + ending())
            write_all(2, b'term-handler-drained\x00\n')
            os._exit(0)
        signal.signal(signal.SIGTERM, finish)
    write_all(1, header())
    if mode in ('partial', 'drain', 'descendant'):
        write_all(1, PAYLOAD[:4096])
        while True:
            signal.pause()
    write_all(1, PAYLOAD + ending())
    write_all(2, b'fake-stderr\x00raw\n')


class ProgressTests(unittest.TestCase):
    def setUp(self):
        # All disposable output lives under this same checkout's target/.
        base = SOURCE.resolve().parents[3] / 'target/apple-m2/network-progress-tests'
        base.mkdir(parents=True, exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(dir=base)
        self.directory = Path(self.temporary.name)

    def tearDown(self):
        try:
            evidence = os.environ.get('DROSS_NETWORK_PROGRESS_EVIDENCE')
            if evidence:
                destination = Path(evidence).resolve()
                if 'results' not in destination.parts or 'target' in destination.parts:
                    raise ValueError('qualification evidence must be under results/')
                destination.mkdir(parents=True, exist_ok=True)
                for file in self.directory.glob('*/result.json'):
                    record = json.loads(file.read_text())
                    record['raw_file_checks'] = {
                        name: {'bytes': (file.parent / f'{name}.bin').stat().st_size,
                               'sha256': hashlib.sha256((file.parent / f'{name}.bin').read_bytes()).hexdigest()}
                        for name in ['stdout', 'stderr']
                    }
                    name = f'{self._testMethodName}-{file.parent.name}.json'
                    with (destination / name).open('x') as output:
                        json.dump(record, output, indent=2)
                        output.write('\n')
        finally:
            self.temporary.cleanup()

    def child(self, mode, bounds=FAST, kind='fixture'):
        return progress.observe(
            [sys.executable, '-B', str(Path(__file__).resolve()), '--child', mode],
            self.directory / mode, None if kind == 'raw' else NONCE, kind, bounds,
        )

    def assert_bytes(self, result, mode, stdout, stderr):
        out = self.directory / mode
        self.assertEqual((out / 'stdout.bin').read_bytes(), stdout)
        self.assertEqual((out / 'stderr.bin').read_bytes(), stderr)
        for stream, expected in [('stdout', stdout), ('stderr', stderr)]:
            chunks = [c for c in result['chunks'] if c['stream'] == stream]
            offset = 0
            for chunk in chunks:
                self.assertEqual(chunk['offset'], offset)
                offset += chunk['bytes']
                self.assertEqual(chunk['total_bytes'], offset)
            self.assertEqual(offset, len(expected))
            self.assertEqual(result['sha256'][stream], hashlib.sha256(expected).hexdigest())
        self.assertEqual(sorted(c['elapsed_ns'] for c in result['chunks']),
                         [c['elapsed_ns'] for c in result['chunks']])

    def test_normal_exact_128k_stream_and_both_raw_channels(self):
        result = self.child('normal')
        self.assertTrue(result['passed'], result)
        self.assertTrue(result['cleanup_verified'])
        self.assertEqual(result['stops'], [])
        self.assertEqual(result['frame']['payload_bytes'], len(PAYLOAD))
        offset = result['frame']['payload_stdout_offset']
        raw = (self.directory / 'normal/stdout.bin').read_bytes()
        self.assertEqual(raw[offset:offset + len(PAYLOAD)], PAYLOAD)
        self.assertEqual(set(result['frame']['markers_elapsed_ns']),
                         {'exec', 'fixture_done', 'file_size', 'file_sha256',
                          'data', 'payload_complete', 'end'})
        self.assert_bytes(result, 'normal', header() + PAYLOAD + ending(), b'fake-stderr\x00raw\n')

    def test_original_cutoff_is_observed_without_stopping_later_success(self):
        result = self.child('late')
        self.assertTrue(result['passed'], result)
        cutoff = result['original_cutoff']
        self.assertIsNotNone(cutoff)
        self.assertEqual(cutoff['scheduled_elapsed_ns'], FAST.original_ns)
        self.assertGreaterEqual(cutoff['observed_elapsed_ns'], FAST.original_ns)
        self.assertEqual(cutoff['bytes']['stdout'], 0)
        self.assertFalse(result['completed_before_original_cutoff'])
        self.assertGreater(result['first_stdout_byte_elapsed_ns'], cutoff['observed_elapsed_ns'])

    def test_partial_timeout_preserves_every_received_byte_and_eof(self):
        result = self.child('partial')
        self.assertTrue(result['timed_out'])
        self.assertFalse(result['passed'])
        self.assertEqual(result['returncode'], -signal.SIGTERM)
        self.assertTrue(result['cleanup_verified'], result)
        self.assertEqual(result['frame']['payload_bytes'], 4096)
        self.assertFalse(result['frame']['payload_hash_matches'])
        self.assertIsNotNone(result['original_cutoff'])
        self.assert_bytes(result, 'partial', header() + PAYLOAD[:4096], b'')

    def test_fixed_default_16s_boundary_and_original_8s_snapshot(self):
        result = self.child('partial', progress.Bounds())
        self.assertTrue(result['timed_out'])
        self.assertTrue(result['cleanup_verified'], result)
        cutoff = result['original_cutoff']
        self.assertEqual(cutoff['scheduled_elapsed_ns'], 8_000_000_000)
        self.assertEqual(cutoff['payload_bytes'], 4096)
        self.assertIn('file_sha256', cutoff['markers_seen'])
        self.assertGreaterEqual(result['stops'][0]['elapsed_ns'], 16_000_000_000)
        self.assert_bytes(result, 'partial', header() + PAYLOAD[:4096], b'')

    def test_term_drain_preserves_more_than_a_pipe_buffer_without_late_success(self):
        result = self.child('drain')
        self.assertTrue(result['timed_out'])
        self.assertFalse(result['passed'])
        self.assertEqual(result['returncode'], 0)
        self.assertTrue(result['cleanup_verified'], result)
        self.assertTrue(result['frame']['frame_complete'])
        self.assertTrue(result['frame']['payload_hash_matches'])
        self.assertTrue(any(c['phase'] == 'term_drain' and c['stream'] == 'stdout'
                            for c in result['chunks']))
        self.assert_bytes(result, 'drain', header() + PAYLOAD + ending(), b'term-handler-drained\x00\n')

    def test_separate_descendant_group_is_killed_and_unrelated_group_survives(self):
        unrelated = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(20)'],
                                     start_new_session=True)
        try:
            result = self.child('descendant')
            self.assertTrue(result['timed_out'])
            self.assertTrue(result['cleanup_verified'], result)
            self.assertEqual(result['remaining_observed_pids'], [])
            self.assertEqual(result['returncode'], -signal.SIGKILL)
            killed = {g for stop in result['stops'] if stop['signal'] == signal.SIGKILL
                      for g in stop['groups']}
            self.assertGreaterEqual(len(killed), 2)
            self.assertNotIn(unrelated.pid, killed)
            self.assertIsNone(unrelated.poll())
        finally:
            unrelated.terminate()
            unrelated.wait(timeout=2)

    def test_group_guard_refuses_unrelated_members_and_reused_identity(self):
        row = progress.Process
        tree = progress.Descendants(100)
        tree.observe([row(100, 1, 100, 'S', 'root'), row(101, 100, 101, 'S', 'child')])
        safe, refused = tree.groups([row(100, 1, 100, 'S', 'root'),
                                     row(101, 1, 101, 'S', 'child'),
                                     row(102, 1, 101, 'S', 'unrelated')])
        self.assertNotIn(101, safe)
        self.assertIn(101, refused)
        tree.observe([row(101, 1, 101, 'S', 'reused')])
        safe, _ = tree.groups([row(101, 1, 101, 'S', 'reused')])
        self.assertEqual(safe, [])

    def test_raw_binary_success_has_no_framing_or_hardware_authority(self):
        result = self.child('raw-normal', kind='raw')
        self.assertTrue(result['passed'], result)
        self.assertTrue(result['transport_passed'])
        self.assertIsNone(result['frame'])
        self.assertIn('no AWOT', result['validation_scope'])
        self.assertIn('hardware validation', result['validation_scope'])
        self.assert_bytes(result, 'raw-normal', RAW_BINARY, b'raw-stderr\xff\x00')

    def test_raw_partial_uses_same_cutoff_and_preserves_binary_bytes(self):
        bounds = progress.Bounds(original_ns=750_000_000, observation_ns=750_000_000,
                                 term_ns=750_000_000, kill_ns=500_000_000)
        result = self.child('raw-partial', bounds=bounds, kind='raw')
        self.assertTrue(result['timed_out'])
        self.assertFalse(result['passed'])
        self.assertFalse(result['transport_passed'])
        self.assertTrue(result['cleanup_verified'], result)
        self.assertIsNone(result['frame'])
        self.assertIsNone(result['original_cutoff']['payload_bytes'])
        self.assertEqual(result['original_cutoff']['markers_seen'], [])
        self.assert_bytes(result, 'raw-partial', RAW_BINARY[:4096], b'raw-stderr\xff\x00')

    def test_fragmented_binary_payload_cannot_inject_protocol_markers(self):
        data = b'\0binary\xff\n' + ending() + header() + b'\0tail'
        frame = progress.Frame(NONCE, 'kmsg')
        for at, byte in enumerate(header(data, 'kmsg') + data + ending()):
            frame.feed(bytes([byte]), at)
        result = frame.result()
        self.assertTrue(result['frame_complete'])
        self.assertTrue(result['payload_hash_matches'])
        self.assertEqual(result['payload_bytes'], len(data))
        frame.feed(b'not chosen file', 1_000_000)
        self.assertFalse(frame.result()['frame_complete'])
        self.assertIn('trailing_stdout', frame.result()['errors'])

    def test_payload_digest_and_declared_length_fail_closed(self):
        frame = progress.Frame(NONCE, 'fixture')
        frame.feed(header() + b'x' + PAYLOAD[1:] + ending(), 1)
        self.assertTrue(frame.result()['frame_complete'])
        self.assertFalse(frame.result()['payload_hash_matches'])
        frame = progress.Frame(NONCE, 'fixture')
        data = header().replace(f'FILE {len(PAYLOAD)} '.encode(), b'FILE 99999999 ')
        frame.feed(data, 1)
        self.assertIn('invalid_file_metadata', frame.result()['errors'])

    def test_remote_script_is_fixed_private_input_and_shell_syntax(self):
        self.assertEqual(progress.Bounds().original_ns, 8_000_000_000)
        self.assertEqual(progress.Bounds().observation_ns, 16_000_000_000)
        for kind in ['kmsg', 'fixture']:
            script = progress.remote_script(NONCE, kind)
            result = subprocess.run(['/bin/sh', '-n'], input=script, text=True,
                                    capture_output=True, timeout=2)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('umask 077', script)
            self.assertIn('chmod 400 "$file"', script)
            self.assertIn('trap ', script)
            self.assertNotIn('printenv', script)
            self.assertEqual(script.count('cat "$file"'), 1)


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == '--child':
        fake_child(sys.argv[2])
    else:
        unittest.main()
