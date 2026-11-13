#!/usr/bin/env python3
"""Local parser, real-shell and bounded-process tests; no SSH/network/hardware."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
BASE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('kmsg_raw_snapshot', BASE / 'kmsg_raw_snapshot.py')
raw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(raw)
observer = raw.load_observer()
NONCE = '82' * 16
PREFIX = f'DROSS_KMSG_RAW_{NONCE} '.encode()
FAST = observer.Bounds(original_ns=180_000_000, observation_ns=180_000_000,
                       term_ns=500_000_000, kill_ns=500_000_000)


def wire(payload=b''):
    return PREFIX + b'EXEC\n' + PREFIX + b'RAW\n' + payload + PREFIX + b'KMSG_DONE\n' + PREFIX + b'END\n'


class Decoder(unittest.TestCase):
    def test_empty_spaces_tabs_backslashes_cr_and_non_utf8_are_exact_bytes(self):
        for payload in [b'', b'one\n', b'\n\n', b'  a\\b\t \r\n', 'unicode π\n'.encode(), b'\xff\xfe\n']:
            plain, decoded = raw.decode(wire(payload), NONCE)
            self.assertEqual(plain, payload)
            self.assertTrue(decoded['framing_passed'], decoded)
            self.assertEqual(decoded['plain_sha256'], hashlib.sha256(payload).hexdigest())

    def test_nonce_order_nul_truncation_trailing_and_reserved_records_fail(self):
        valid = wire(b'actual record\n')
        candidates = [valid.replace(NONCE.encode(), b'0'*32, 1),
            valid.replace(b'RAW\n', b'KMSG_DONE\n', 1), valid.replace(b'actual', b'act\x00ual'),
            valid[:-1], valid + b'extra\n', wire(b'no LF'),
            wire(PREFIX + b'END\n'), wire(b'DROSS_KMSG_RAW_' + b'0'*32 + b' RAW\n')]
        for candidate in candidates:
            with self.subTest(candidate=candidate[-90:]):
                self.assertFalse(raw.decode(candidate, NONCE)[1]['framing_passed'])
        for size in range(len(valid)):
            self.assertFalse(raw.decode(valid[:size], NONCE)[1]['framing_passed'])

    def test_size_caps_and_complete_lf_partial_evidence(self):
        payload = b'x'*(raw.MAX_PLAIN_BYTES-1) + b'\n'
        self.assertTrue(raw.decode(wire(payload), NONCE)[1]['framing_passed'])
        self.assertFalse(raw.decode(wire(payload+b'\n'), NONCE)[1]['framing_passed'])
        self.assertFalse(raw.decode(b'x'*(raw.MAX_RAW_BYTES+1), NONCE)[1]['framing_passed'])
        partial = PREFIX+b'EXEC\n'+PREFIX+b'RAW\nfirst\nunfinished'
        plain, decoded = raw.decode(partial, NONCE)
        self.assertEqual(plain, b'first\n')
        self.assertFalse(decoded['framing_passed'])

    def test_fixed_production_bounds_and_no_post_snapshot_external_command_source(self):
        self.assertEqual(raw.DEADLINE_NS, 8_000_000_000)
        script = raw.remote_script(NONCE)
        post = script.split('/usr/bin/kmsg || exit 73\n', 1)[1]
        self.assertIsNone(re.search(r'\$\((?!\()', post))
        for forbidden in ['`', '/bin/', 'chmod', 'wc ', 'sha256', 'gzip', 'cat ', 'trap ', 'read ', '/tmp/', 'mkdir']:
            self.assertNotIn(forbidden, post)
        for invalid in ['', '../foo', '0'*31, 'g'*32]:
            with self.assertRaises(ValueError): raw.remote_script(invalid)


# The local shell is an actual Bash process, not an emulated shell parser.
# The exporter uses only printf/exit around its fixture helper. Guest ASH and
# the real helper are qualified separately; this test is not that guest run.
GUARD = r'''
snapshot_returned=0
guard() {
    if [ "$snapshot_returned" -eq 0 ]; then return; fi
    first=${BASH_COMMAND%% *}
    case "$first" in
        printf|read|unset|break|return|exit|:|'[') return ;;
        [a-zA-Z_]*=*) return ;;
    esac
    printf 'DENIED post-snapshot command: %s\n' "$BASH_COMMAND" >&2
    exit 99
}
set -T
trap guard DEBUG
fixture_kmsg() {
    /bin/cat "$FIXTURE" || return 73
    snapshot_returned=1
    return 0
}
'''


def shell_fixture(directory, payload, *, injection=''):
    fixture = directory / 'fixture'
    fixture.write_bytes(payload)
    script = raw.remote_script(NONCE)
    script = script.replace('/usr/bin/kmsg || exit 73', 'fixture_kmsg || exit 73')
    if injection:
        script = script.replace("printf 'DROSS_KMSG_RAW_", injection+"\nprintf 'DROSS_KMSG_RAW_", 2)
        # The second injected command runs only after the fixture has returned.
    env = dict(os.environ, FIXTURE=str(fixture), TEST_DIR=str(directory), LC_ALL='C')
    return ['/bin/bash', '-c', GUARD+script], env


def record_shell(name, payload, child):
    if not os.environ.get('KMSG_RAW_TEST_EVIDENCE'): return
    root=Path(os.environ['KMSG_RAW_TEST_EVIDENCE'])
    root.mkdir(parents=True,exist_ok=True)
    name=name+'-'+hashlib.sha256(payload).hexdigest()[:12]
    (root/(name+'.stdout.bin')).write_bytes(child.stdout)
    (root/(name+'.stderr.bin')).write_bytes(child.stderr)
    (root/(name+'.json')).write_text(json.dumps({'shell':'/bin/bash','returncode':child.returncode,
        'fixture_bytes':len(payload),'fixture_sha256':hashlib.sha256(payload).hexdigest(),
        'script_sha256':hashlib.sha256(raw.remote_script(NONCE).encode()).hexdigest()},indent=2)+'\n')


class Shell(unittest.TestCase):
    def test_actual_shell_preserves_complete_records_and_uses_only_builtins_after_kmsg(self):
        for payload in [b'', b'\n', b'  spaces\t\\backslash\r\n\n', 'π words\n'.encode(), b'\xff\n']:
            with self.subTest(payload=payload), tempfile.TemporaryDirectory() as td:
                command, env = shell_fixture(Path(td), payload)
                child = subprocess.run(command, env=env, capture_output=True, timeout=5)
                record_shell('shell-exact',payload,child)
                self.assertEqual(child.returncode, 0, child.stderr)
                plain, decoded = raw.decode(child.stdout, NONCE)
                self.assertTrue(decoded['framing_passed'], decoded)
                self.assertEqual(plain, payload)
                self.assertNotIn(b'DENIED', child.stderr)

    def test_trap_actually_denies_an_injected_external_command_after_snapshot(self):
        with tempfile.TemporaryDirectory() as td:
            command, env = shell_fixture(Path(td), b'valid\n', injection='/bin/true')
            child = subprocess.run(command, env=env, capture_output=True, timeout=5)
            record_shell('shell-denied-external',b'valid\n',child)
            self.assertEqual(child.returncode, 99, child.stderr)
            self.assertIn(b'DENIED post-snapshot command: /bin/true', child.stderr)
            self.assertFalse(raw.decode(child.stdout, NONCE)[1]['framing_passed'])

    def test_helper_stdout_preserves_invalid_bytes_for_host_rejection(self):
        for payload in [b'a\x00b\n', b'partial', b'complete\npartial', b'x'*raw.MAX_PLAIN_BYTES+b'\n']:
            with self.subTest(length=len(payload)), tempfile.TemporaryDirectory() as td:
                command, env = shell_fixture(Path(td), payload)
                child = subprocess.run(command, env=env, capture_output=True, timeout=5)
                record_shell('shell-invalid',payload,child)
                self.assertEqual(child.returncode,0,child.stderr)
                self.assertEqual(child.stdout,wire(payload))
                self.assertFalse(raw.decode(child.stdout, NONCE)[1]['framing_passed'])


def fake_child(mode):
    if mode == 'valid': os.write(1, wire(b'raw actual record\n'))
    elif mode == 'empty': os.write(1, wire())
    elif mode == 'missing-end': os.write(1, wire(b'partial evidence\n').split(PREFIX+b'KMSG_DONE')[0])
    elif mode == 'overflow': os.write(1, b'x'*(raw.MAX_RAW_BYTES+4096))
    elif mode == 'stderr-overflow': os.write(2, b'x'*(raw.MAX_STDERR_BYTES+4096))
    elif mode in ('stall','late-end'):
        frame=wire(b'partial evidence\n');at=frame.index(PREFIX+b'KMSG_DONE')
        os.write(1,frame[:at])
        if mode=='late-end':
            def finish(_signal,_frame): os.write(1,frame[at:]);os._exit(0)
            signal.signal(signal.SIGTERM,finish)
        while True: signal.pause()


class Capture(unittest.TestCase):
    def test_local_process_transport_success_empty_and_failure_cleanup(self):
        for mode in ['valid','empty','missing-end','stall','late-end','overflow','stderr-overflow']:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as td:
                out=(Path(os.environ['KMSG_RAW_TEST_EVIDENCE'])/('capture-'+mode)
                     if os.environ.get('KMSG_RAW_TEST_EVIDENCE') else Path(td)/'capture')
                result=raw.capture(observer,[sys.executable,__file__,'--fake-child',mode],out,NONCE,bounds=FAST)
                self.assertEqual(result['passed'],mode in ('valid','empty'),result)
                if mode not in ('overflow','stderr-overflow'):
                    self.assertTrue(result['cleanup_verified'],result)
                else:
                    observed=json.loads((out/'result.json').read_text())
                    self.assertFalse(result['cleanup_verified'])
                    self.assertEqual(observed['remaining_observed_pids'],[])
                    self.assertTrue(observed['limit_exceeded'])
                self.assertEqual(result['plain_log']['complete'],result['passed'])
                retained=(out/'stdout.bin').read_bytes()
                self.assertEqual(hashlib.sha256(retained).hexdigest(),result['raw_streams']['stdout']['sha256'])
                if mode=='late-end':
                    self.assertTrue(result['decoded']['framing_passed'])
                    self.assertFalse(result['completed_before_original_cutoff'])
                if mode in ('stall','missing-end'):
                    self.assertEqual(Path(result['plain_log']['path']).read_bytes(),b'partial evidence\n')


if __name__ == '__main__':
    if len(sys.argv)==3 and sys.argv[1]=='--fake-child': fake_child(sys.argv[2])
    else: unittest.main()
