#!/usr/bin/env python3
"""Host-only byte/limit/deadline qualification; no SSH, gpuq or hardware."""
import gzip
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import random
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

BASE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('network_progress', BASE / 'network-progress.py')
progress = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = progress
spec.loader.exec_module(progress)
import kmsg_transport as transport

NONCE = '2a' * 16
PREFIX = f'DROSS_KMSG_{NONCE} '.encode()
PAYLOAD = b''.join((f'cold word={i:04d} before=0x00000000 after=0x00000000 deny=1\n'.encode() * 4)
                   for i in range(447)) + bytes(range(256)) * 8 + PREFIX + b'END\n\x00\xff'
STAGE_WIRE = b''.join(PREFIX + f'STAGE {stage} 15.{n:02d}\n'.encode()
                      for n, stage in enumerate(transport.GUEST_STAGES))
FAST = progress.Bounds(original_ns=250_000_000, observation_ns=250_000_000,
                       term_ns=500_000_000, kill_ns=500_000_000)


def wire(payload=PAYLOAD, *, declared=None, digest=None, compressed=None):
    size = len(payload) if declared is None else declared
    digest = hashlib.sha256(payload).hexdigest() if digest is None else digest
    compressed = gzip.compress(payload, mtime=0) if compressed is None else compressed
    return (PREFIX + b'EXEC\n' + PREFIX + b'KMSG_DONE\n' + PREFIX +
            f'FILE {size} {digest}\n'.encode() + PREFIX + b'GZIP\n' + compressed + PREFIX + b'END\n')


def write_all(fd, data):
    while data:
        n = os.write(fd, data)
        data = data[n:]


def fake_child(mode):
    if mode == 'overflow-stdout':
        write_all(1, b'x' * (transport.MAX_RAW_BYTES + 4096))
    elif mode == 'overflow-stderr':
        write_all(2, b'\x00\xff' * (transport.MAX_STDERR_BYTES // 2 + 2048))
    elif mode in ('kex-stall', 'gzip-stall'):
        write_all(2, b'debug1: Connection established.\n'
                    b'debug1: expecting SSH2_MSG_KEX_ECDH_REPLY\n')
        if mode == 'gzip-stall':
            write_all(2, b'debug1: SSH2_MSG_KEX_ECDH_REPLY received\n'
                        b'Authenticated to fixture using "publickey".\n')
            for n, stage in enumerate(transport.GUEST_STAGES[:4]):
                write_all(2, PREFIX + f'STAGE {stage} 15.{n:02d}\n'.encode())
            body = wire(random.Random(78).randbytes(40000))
            end = body.index(b'GZIP\n') + 5
            write_all(1, body[:end + 8192])
        while True:
            signal.pause()
    elif mode in ('valid', 'missing-stage', 'bad-stage-clock'):
        write_all(1, wire())
        stages = (STAGE_WIRE.rsplit(PREFIX, 1)[0] if mode == 'missing-stage' else
                  STAGE_WIRE.replace(b'15.03', b'14.99') if mode == 'bad-stage-clock' else STAGE_WIRE)
        write_all(2, b'diagnostic stderr\x00\xff\n' + stages)
    elif mode == 'truncated':
        write_all(1, wire()[:-60])
    elif mode == 'corrupt':
        data = gzip.compress(PAYLOAD, mtime=0)
        write_all(1, wire(compressed=data[:-8] + bytes([data[-8] ^ 1]) + data[-7:]))
    elif mode in ('timeout', 'late-complete'):
        raw = wire()
        if mode == 'late-complete':
            def finish(_sig, _frame):
                write_all(1, raw)
                write_all(2, STAGE_WIRE)
                os._exit(0)
            signal.signal(signal.SIGTERM, finish)
        else:
            write_all(1, raw[:raw.index(b'GZIP\n') + 5])
        while True:
            signal.pause()


class DecoderTests(unittest.TestCase):
    def test_lossless_large_binary_snapshot_and_empty_log(self):
        for payload in [PAYLOAD, b'']:
            raw = wire(payload)
            plain, result = transport.decode(raw, NONCE)
            self.assertEqual(plain, payload)
            self.assertTrue(result['integrity_passed'], result)
            self.assertEqual(result['plain_sha256'], hashlib.sha256(payload).hexdigest())
            off, n = result['gzip_stdout_offset'], result['gzip_bytes']
            self.assertEqual(gzip.decompress(raw[off:off+n]), payload)
        self.assertLess(len(wire()), len(PAYLOAD) // 10)

    def test_incompressible_maximum_input_has_room_for_gzip_framing(self):
        payload = random.Random(20261112).randbytes(transport.MAX_PLAIN_BYTES)
        raw = wire(payload)
        self.assertLess(len(raw), transport.MAX_RAW_BYTES)
        plain, result = transport.decode(raw, NONCE)
        self.assertTrue(result['integrity_passed'], result)
        self.assertEqual(plain, payload)

    def test_crc_truncation_concatenation_trailing_and_nonce_rejected(self):
        data = gzip.compress(PAYLOAD, mtime=0)
        cases = {
            'crc': wire(compressed=data[:-8] + bytes([data[-8] ^ 1]) + data[-7:]),
            'truncated': wire(compressed=data[:-5]),
            'missing-footer': wire()[:-5],
            'second-member': wire(compressed=data + gzip.compress(b'extra')),
            'trailing': wire() + b'extra',
            'wrong-nonce': wire().replace(PREFIX, b'DROSS_KMSG_' + b'00' * 16 + b' ', 1),
            'prefix-junk': b'noise\n' + wire(),
            'bad-order': wire().replace(b'EXEC\n', b'KMSG_DONE\n', 1),
            'long-header': b'x' * 513 + wire(),
            'wrong-hash': wire(digest='0' * 64),
            'short-length': wire(declared=len(PAYLOAD) - 1),
            'long-length': wire(declared=len(PAYLOAD) + 1),
        }
        for name, raw in cases.items():
            with self.subTest(name=name):
                _, result = transport.decode(raw, NONCE)
                self.assertFalse(result['integrity_passed'])
                self.assertTrue(result['errors'])

    def test_limits_reject_before_unbounded_decompression(self):
        plain, result = transport.decode(wire(declared=transport.MAX_PLAIN_BYTES + 1), NONCE)
        self.assertEqual(plain, b'')
        self.assertIn('plain_size_limit', result['errors'])
        plain, result = transport.decode(wire(b'x' * (2 * transport.MAX_PLAIN_BYTES), declared=1), NONCE)
        self.assertEqual(plain, b'xx')
        self.assertIn('decoded_length_exceeds_declaration', result['errors'])
        plain, result = transport.decode(b'x' * (transport.MAX_RAW_BYTES + 1), NONCE)
        self.assertEqual(plain, b'')
        self.assertIn('raw_size_limit', result['errors'])

    def test_timing_uses_completed_read_offsets_and_separate_guest_clock(self):
        stderr = (b'debug1: Connection established.\n' + PREFIX + b'STAGE EXEC 15.25\n'
                  + PREFIX + b'STAGE SNAPSHOT_DONE 15.26\n')
        split = stderr.index(b'STAGE EXEC') + 3
        observed = {'chunks': [
            {'stream': 'stderr', 'offset': 0, 'bytes': split, 'elapsed_ns': 100, 'phase': 'observation'},
            {'stream': 'stderr', 'offset': split, 'bytes': len(stderr) - split,
             'elapsed_ns': 200, 'phase': 'observation'}],
            'bounds_ns': {'observation_ns': 8000000000}}
        result = transport.timing(b'', stderr, NONCE, observed, {})
        self.assertEqual(result['events'][0]['host_observed_elapsed_ns'], 100)
        self.assertEqual(result['events'][1]['host_observed_elapsed_ns'], 200)
        self.assertEqual(result['events'][1]['guest_uptime_ns'], 15_250_000_000)
        self.assertEqual(result['guest_stages_received'], ['EXEC', 'SNAPSHOT_DONE'])
        self.assertEqual(result['guest_timing_errors'], [])
        self.assertIn('no clock synchronization', result['scope'])

    def test_guest_clock_regression_order_and_partial_lines_are_explicit(self):
        stderr = (PREFIX + b'STAGE EXEC 15.25\n' + PREFIX + b'STAGE GZIP_DONE 15.20\n'
                  + PREFIX + b'STAGE END invalid\n' + PREFIX + b'STAGE END 16.00')
        observed = {'chunks': [], 'bounds_ns': {'observation_ns': 8000000000}}
        result = transport.timing(b'', stderr, NONCE, observed, {})
        self.assertEqual(result['guest_timing_errors'],
                         ['guest_stage_order', 'guest_uptime_regression', 'invalid_guest_stage_line'])
        self.assertEqual(result['guest_stages_received'], ['EXEC', 'GZIP_DONE'])
        self.assertTrue(all(e['host_observed_elapsed_ns'] is None for e in result['events']))

    def test_remote_fixed_input_no_plain_stream_or_budget_switch(self):
        script = transport.remote_script(NONCE)
        self.assertIn('/usr/bin/kmsg "$file"', script)
        self.assertIn('$b gzip -c "$file"', script)
        self.assertIn('$b chmod 400 "$file"', script)
        self.assertIn('read -r up idle < /proc/uptime', script)
        self.assertIn('stage GZIP_DONE || exit 78', script)
        self.assertIn(f'[ "$size" -le {transport.MAX_PLAIN_BYTES} ]', script)
        self.assertNotIn("trap ", script)
        self.assertNotIn("rm -", script)
        self.assertNotIn("rmdir", script)
        self.assertNotIn('cat "$file"', script)
        with self.assertRaises(ValueError):
            transport.remote_script("'; arbitrary-command")
        source = (BASE / 'capture-network.py').read_text()
        self.assertIn("'ssh', '-T', '-vvv'", source)
        self.assertNotIn("'-E',", source)
        self.assertIn("debug = Path(result['raw_streams']['stderr']['path']).read_bytes()", source)
        self.assertIn('transport.capture(observer, ssh,', source)
        self.assertIn('transport_path, run_path', source)
        self.assertIn("if not result['passed']:", source)


class CaptureTests(unittest.TestCase):
    def setUp(self):
        base = BASE.parents[2] / 'target/kmsg-capture/tests'
        base.mkdir(parents=True, exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(dir=base)
        self.out = Path(self.temp.name)

    def tearDown(self):
        evidence = os.environ.get('DROSS_KMSG_TRANSPORT_EVIDENCE')
        if evidence:
            target = Path(evidence)
            if 'results' not in target.parts or 'target' in target.parts:
                raise ValueError('evidence must be persistent results')
            target.mkdir(parents=True, exist_ok=True)
            for path in self.out.glob('*/capture.json'):
                record = json.loads(path.read_text())
                record['observer'] = json.loads(path.with_name('result.json').read_text())
                record['retained_file_checks'] = {p.name: {'bytes': p.stat().st_size,
                    'sha256': hashlib.sha256(p.read_bytes()).hexdigest()}
                    for p in path.parent.iterdir() if p.suffix in ('.bin', '.log')}
                with (target / f'{self._testMethodName}-{path.parent.name}.json').open('x') as file:
                    json.dump(record, file, indent=2); file.write('\n')
        self.temp.cleanup()

    def capture(self, mode, bounds=FAST):
        return transport.capture(progress,
            [sys.executable, '-B', str(Path(__file__).resolve()), '--child', mode],
            self.out / mode, NONCE, bounds=bounds)

    def test_success_preserves_original_wire_stderr_and_exact_plain_hashes(self):
        result = self.capture('valid')
        self.assertTrue(result['passed'], result)
        self.assertEqual(Path(result['plain_log']['path']).read_bytes(), PAYLOAD)
        for stream, expected in [('stdout', wire()), ('stderr', b'diagnostic stderr\x00\xff\n' + STAGE_WIRE)]:
            raw = result['raw_streams'][stream]
            self.assertEqual(Path(raw['path']).read_bytes(), expected)
            self.assertEqual(raw['sha256'], hashlib.sha256(expected).hexdigest())
            self.assertTrue(raw['eof_observed'])
        self.assertEqual(result['plain_log']['sha256'], hashlib.sha256(PAYLOAD).hexdigest())

    def test_corrupt_transport_exit_zero_is_not_capture_success(self):
        result = self.capture('corrupt')
        self.assertTrue(result['transport_passed'], result)
        self.assertFalse(result['passed'])
        self.assertFalse(result['plain_log']['complete'])
        self.assertTrue(result['plain_log']['path'].endswith('.partial.log'))
        self.assertIn('corrupt_gzip', result['decoded']['errors'])
        self.assertEqual(len(Path(result['raw_streams']['stdout']['path']).read_bytes()), len(wire()))

    def test_truncated_exit_zero_preserves_raw_and_rejects_plain_completion(self):
        result = self.capture('truncated')
        self.assertTrue(result['transport_passed'], result)
        self.assertFalse(result['passed'])
        self.assertFalse(result['plain_log']['complete'])
        self.assertEqual(Path(result['raw_streams']['stdout']['path']).read_bytes(), wire()[:-60])
        self.assertTrue(result['errors'])
        self.assertTrue(result['plain_log']['path'].endswith('.partial.log'))

    def test_complete_term_drain_remains_failed_timeout(self):
        result = self.capture('late-complete')
        self.assertTrue(result['decoded']['integrity_passed'], result)
        self.assertTrue(result['timed_out'])
        self.assertEqual(result['returncode'], 0)
        self.assertFalse(result['passed'])
        self.assertFalse(result['plain_log']['complete'])
        self.assertIn('original_deadline_not_met', result['errors'])
        self.assertEqual(Path(result['plain_log']['path']).read_bytes(), PAYLOAD)

    def test_completion_check_cannot_hide_time_spent_past_original_budget(self):
        refresh = progress.Descendants.refresh
        calls = 0
        def slow_completion(tree):
            nonlocal calls
            calls += 1
            rows = refresh(tree)
            if calls == 2:
                time.sleep(.35)
            return rows
        with patch.object(progress.Descendants, 'refresh', slow_completion):
            result = self.capture('valid')
        observed = json.loads(Path(result['transport_result']).read_text())
        self.assertTrue(result['decoded']['integrity_passed'], result)
        self.assertGreaterEqual(observed['completion_elapsed_ns'], FAST.observation_ns)
        self.assertTrue(result['timed_out'])
        self.assertFalse(result['completed_before_original_cutoff'])
        self.assertFalse(result['passed'])

    def test_real_eight_second_bound_is_unchanged(self):
        command = [sys.executable, '-B', str(Path(__file__).resolve()), '--child', 'timeout']
        result = transport.capture(progress, command, self.out / 'timeout', NONCE)
        observed = json.loads((self.out / 'timeout/result.json').read_text())
        self.assertEqual(observed['bounds_ns']['original_ns'], 8_000_000_000)
        self.assertEqual(observed['bounds_ns']['observation_ns'], 8_000_000_000)
        self.assertGreaterEqual(observed['stops'][0]['elapsed_ns'], 8_000_000_000)
        self.assertLess(observed['stops'][0]['elapsed_ns'], 9_000_000_000)
        self.assertTrue(result['timed_out'])
        self.assertFalse(result['passed'])
        self.assertTrue(observed['cleanup_verified'], observed)
        self.assertTrue(result['decoded']['kmsg_completed'])
        self.assertIn('truncated_gzip', result['decoded']['errors'])

    def test_both_raw_limits_stop_and_preserve_exact_observed_prefix(self):
        for stream, cap, pattern in [('stdout', transport.MAX_RAW_BYTES, b'x'),
                                     ('stderr', transport.MAX_STDERR_BYTES, b'\x00\xff')]:
            result = self.capture('overflow-' + stream)
            self.assertFalse(result['passed'])
            record = result['raw_streams'][stream]
            self.assertTrue(record['size_limit_exceeded'])
            self.assertEqual(record['bytes'], cap + 1)
            raw = Path(record['path']).read_bytes()
            expected = (pattern * (cap + 1))[:cap + 1]
            self.assertEqual(raw, expected)
            self.assertEqual(record['sha256'], hashlib.sha256(expected).hexdigest())
            observer = json.loads(Path(result['transport_result']).read_text())
            self.assertEqual(observer['observer_error'], 'StreamLimitExceeded')
            self.assertEqual(observer['remaining_observed_pids'], [])
            self.assertIn(stream, observer['forced_pipe_close'])

    def test_missing_or_regressing_guest_stage_refuses_otherwise_valid_stream(self):
        for mode in ['missing-stage', 'bad-stage-clock']:
            result = self.capture(mode)
            self.assertTrue(result['transport_passed'], result)
            self.assertTrue(result['decoded']['integrity_passed'], result)
            self.assertFalse(result['timing']['guest_timing_complete'])
            self.assertFalse(result['passed'])
            self.assertIn('guest_timing_incomplete_or_invalid', result['errors'])
            self.assertFalse(result['plain_log']['complete'])

    def test_distinct_handshake_and_body_stalls_remain_failed_at_same_gate(self):
        kex = self.capture('kex-stall')
        body = self.capture('gzip-stall')
        for result in [kex, body]:
            self.assertTrue(result['timed_out'])
            self.assertFalse(result['passed'])
            self.assertFalse(result['plain_log']['complete'])
            self.assertEqual(json.loads(Path(result['transport_result']).read_text())['bounds_ns'], vars(FAST))
        self.assertEqual(kex['timing']['last_ssh_event'], 'ssh_waiting_kex_reply')
        self.assertEqual(kex['timing']['guest_stages_received'], [])
        self.assertEqual(kex['timing']['gzip_bytes_observed'], 0)
        self.assertEqual(body['timing']['last_ssh_event'], 'ssh_authenticated')
        self.assertEqual(body['timing']['guest_stages_received'], list(transport.GUEST_STAGES[:4]))
        self.assertEqual(body['timing']['gzip_bytes_observed'], 8192)
        self.assertNotIn('GZIP_DONE', body['timing']['guest_stages_received'])
        self.assertIn('Missing milestones do not identify', body['timing']['scope'])

    def test_stream_limit_validation_precedes_child_or_output(self):
        for limits in [{'other': 1}, {'stdout': 0}, {'stdout': True}]:
            with self.assertRaises(ValueError):
                progress.observe(['no-such-program'], self.out / 'invalid', '', 'raw',
                                 stream_limits=limits)
            self.assertFalse((self.out / 'invalid').exists())


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == '--child':
        fake_child(sys.argv[2])
    else:
        unittest.main()
