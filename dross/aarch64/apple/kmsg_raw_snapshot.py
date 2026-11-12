#!/usr/bin/env python3
"""Separate bounded raw kmsg snapshot diagnostic; no guest hash/compression claim."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import secrets
import sys

sys.dont_write_bytecode = True

MAX_PLAIN_BYTES = 1024 * 1024 + 16384
MAX_LINES = MAX_PLAIN_BYTES
MAX_RAW_BYTES = MAX_PLAIN_BYTES + 65536
MAX_STDERR_BYTES = 65536
DEADLINE_NS = 8_000_000_000
RESERVED = b'DROSS_KMSG_RAW_'
SCRIPT_ARGUMENT = '@KMSG_RAW_SCRIPT@'


def _prefix(nonce):
    if not isinstance(nonce, str) or not re.fullmatch('[0-9a-f]{32}', nonce):
        raise ValueError('invalid nonce')
    return f'DROSS_KMSG_RAW_{nonce}'


def remote_script(nonce):
    """The existing helper writes its bounded snapshot directly to stdout.

    Only builtin printf/exit run after it returns. There is no guest file,
    shell read loop, count/hash pipeline, compression or cleanup child.
    """
    prefix = _prefix(nonce)
    return f'''printf '{prefix} EXEC\\n{prefix} RAW\\n' || exit 72
/usr/bin/kmsg || exit 73
printf '{prefix} KMSG_DONE\\n{prefix} END\\n' || exit 74
'''


def decode(raw, nonce):
    """Validate a bounded raw frame without UTF-8 conversion or shell rewriting.

    NUL, partial LF records and reserved control-marker payloads are rejected.
    Counts and hashes describe host-received bytes only. Incomplete captures
    retain complete LF records as partial evidence; stdout.bin retains all
    original bytes. There is no guest-file or guest-count assertion.
    """
    prefix = _prefix(nonce).encode() + b' '
    result = {'encoding': 'raw-lf-records', 'remote_exec_started': False,
              'kmsg_completed': False, 'raw_started': False,
              'frame_complete': False, 'errors': []}
    errors = result['errors']

    def finish(plain):
        result.update(plain_bytes=len(plain), plain_lines=plain.count(b'\n'),
                      plain_sha256=hashlib.sha256(plain).hexdigest())
        result['framing_passed'] = result['frame_complete'] and not errors
        return plain, result

    if len(raw) > MAX_RAW_BYTES:
        errors.append('raw_size_limit')
        return finish(b'')
    if b'\x00' in raw:
        errors.append('nul_byte')
        return finish(b'')
    offset = 0
    for label, field in [(b'EXEC', 'remote_exec_started'), (b'RAW', 'raw_started')]:
        end = raw.find(b'\n', offset, offset + 129)
        if end < 0:
            errors.append('missing_or_oversized_header')
            return finish(b'')
        if raw[offset:end] != prefix + label:
            errors.append('unexpected_marker_order_or_nonce')
            return finish(b'')
        result[field] = True
        offset = end + 1
    body = raw[offset:]
    control = re.search(RESERVED, body)
    if control:
        plain = body[:control.start()]
        tail = body[control.start():]
        done = prefix + b'KMSG_DONE\n'
        if tail.startswith(done):
            result['kmsg_completed'] = True
        if tail == done + prefix + b'END\n':
            result['frame_complete'] = True
        else:
            errors.append('unexpected_control_or_trailing_bytes')
    else:
        errors.append('missing_end')
        plain = body[:body.rfind(b'\n') + 1]
        if body and not body.endswith(b'\n'):
            errors.append('partial_lf_record')
    if plain and not plain.endswith(b'\n'):
        errors.append('partial_lf_record')
        plain = plain[:plain.rfind(b'\n') + 1]
    if len(plain) > MAX_PLAIN_BYTES or plain.count(b'\n') > MAX_LINES:
        errors.append('plain_size_limit')
        plain = b''
    return finish(plain)


def load_observer():
    path = Path(__file__).with_name('network-progress.py')
    spec = importlib.util.spec_from_file_location('kmsg_raw_network_progress', path)
    observer = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = observer
    spec.loader.exec_module(observer)
    return observer


def capture(observer, command, out, nonce, *, bounds=None):
    """Use the existing raw observer unchanged, with the original fixed 8s cap.

    bounds injection is for local CPU fixtures only. The public CLI has no
    timeout/size override. Authentication is the caller's SSH responsibility.
    """
    _prefix(nonce)
    out = Path(out)
    if bounds is None:
        bounds = observer.Bounds(original_ns=DEADLINE_NS, observation_ns=DEADLINE_NS)
    observed = observer.observe(command, out, '', 'raw', bounds,
        stream_limits={'stdout': MAX_RAW_BYTES, 'stderr': MAX_STDERR_BYTES})
    raw = (out / 'stdout.bin').read_bytes()
    plain, decoded = decode(raw, nonce)
    passed = observed['passed'] and observed['completed_before_original_cutoff'] and decoded['framing_passed']
    errors = list(decoded['errors'])
    if not observed['passed']:
        errors.append('transport_or_cleanup_failed')
    if not observed['completed_before_original_cutoff']:
        errors.append('original_deadline_not_met')
    path = out / ('kmsg.raw.log' if passed else 'kmsg.raw.partial.log')
    path.write_bytes(plain)
    result = {'passed': bool(passed), 'errors': errors, 'nonce': nonce,
              'timed_out': observed['timed_out'], 'returncode': observed['returncode'],
              'transport_passed': observed['transport_passed'],
              'completed_before_original_cutoff': observed['completed_before_original_cutoff'],
              'cleanup_verified': observed['cleanup_verified'],
              'transport_result': str(out / 'result.json'), 'decoded': decoded,
              'raw_streams': {name: {'path': str(out / f'{name}.bin'),
                  'bytes': observed['bytes'][name], 'sha256': observed['sha256'][name]}
                  for name in ('stdout', 'stderr')},
              'plain_log': {'path': str(path), 'bytes': len(plain),
                  'sha256': hashlib.sha256(plain).hexdigest(), 'complete': bool(passed)},
              'scope': 'Separate raw diagnostic. Caller-authenticated SSH and host hashes; no guest-file SHA/count, gzip qualification, pre-core readiness, native receipt or hardware acceptance.'}
    (out / 'capture.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--command-json', type=Path, required=True,
        help='JSON argv with exactly one @KMSG_RAW_SCRIPT@ argument; caller supplies authenticated SSH')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--nonce', default=None)
    args = parser.parse_args()
    nonce = args.nonce if args.nonce is not None else secrets.token_hex(16)
    try:
        script = remote_script(nonce)
        command = json.loads(args.command_json.read_text())
        if not isinstance(command, list) or not command or not all(isinstance(x, str) for x in command) or command.count(SCRIPT_ARGUMENT) != 1:
            raise ValueError('command must be a nonempty string argv with one script argument')
        out = args.out.resolve()
        if out.exists() or 'results' not in out.parts or 'target' in out.parts:
            raise ValueError('out must be a new persistent results directory')
    except (OSError, ValueError, TypeError) as error:
        parser.error(str(error))
    command = [script if value == SCRIPT_ARGUMENT else value for value in command]
    result = capture(load_observer(), command, out, nonce)
    print(json.dumps({'passed': result['passed'], 'timed_out': result['timed_out'],
                      'capture': str(out / 'capture.json')}))
    raise SystemExit(0 if result['passed'] else 1)


if __name__ == '__main__':
    main()
