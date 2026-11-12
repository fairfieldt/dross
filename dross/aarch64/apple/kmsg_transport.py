#!/usr/bin/env python3
"""Bounded gzip transport for the fixed RAM kmsg snapshot; no hardware authority."""
import hashlib
import json
import re
import zlib

MAX_PLAIN_BYTES = 1024 * 1024 + 16384  # Same bounded final read as network-progress.
MAX_RAW_BYTES = MAX_PLAIN_BYTES + 65536
MAX_STDERR_BYTES = 65536
DEADLINE_NS = 8_000_000_000


def remote_script(nonce):
    """Exact BusyBox gzip -c input qualified against the retained source58b rootfs.

    /tmp RAM backing still requires the reviewed read-only-FSD packet. No caller
    path, applet, compression mode or budget is selected by a product option.
    """
    if not re.fullmatch('[0-9a-f]{32}', nonce):
        raise ValueError('invalid nonce')
    prefix = f'DROSS_KMSG_{nonce}'
    return f'''umask 077
dir=/tmp/dross-kmsg-{nonce}
b=/bin/busybox
$b mkdir "$dir" || exit 71
file="$dir/payload"
trap '$b rm -f "$file"; $b rmdir "$dir"' EXIT
printf '{prefix} EXEC\n'
/usr/bin/kmsg "$file" || exit 72
printf '{prefix} KMSG_DONE\n'
$b chmod 400 "$file" || exit 73
size=$($b wc -c < "$file") || exit 74
size=$((size + 0))
[ "$size" -le {MAX_PLAIN_BYTES} ] || exit 75
sum=$($b sha256sum "$file") || exit 76
sum=${{sum%% *}}
printf '{prefix} FILE %s %s\n' "$size" "$sum"
printf '{prefix} GZIP\n'
$b gzip -c "$file" || exit 77
printf '{prefix} END\n'
'''


def decode(raw, nonce):
    """One gzip member only, bounded output, CRC/trailer plus exact file hash.

    Return exact plain bytes (possibly partial) and explicit integrity metadata.
    Gzip EOF frames the binary member: a marker inside compressed data is inert.
    """
    if not re.fullmatch('[0-9a-f]{32}', nonce):
        raise ValueError('invalid nonce')
    result = {'encoding': 'gzip', 'remote_exec_started': False,
              'kmsg_completed': False, 'declared_bytes': None,
              'declared_sha256': None, 'frame_complete': False,
              'gzip_complete': False, 'plain_hash_matches': False, 'errors': []}
    plain = bytearray()
    def fail(reason):
        result['errors'].append(reason)
    prefix = f'DROSS_KMSG_{nonce} '.encode()
    offset = 0
    if len(raw) > MAX_RAW_BYTES:
        fail('raw_size_limit')
    else:
        for expected in [b'EXEC', b'KMSG_DONE', b'FILE', b'GZIP']:
            end = raw.find(b'\n', offset, offset + 513)
            if end < 0:
                fail('missing_or_oversized_header')
                break
            line, offset = raw[offset:end], end + 1
            if expected == b'FILE':
                match = re.fullmatch(re.escape(prefix) + rb'FILE (0|[1-9][0-9]{0,7}) ([0-9a-f]{64})', line)
                if not match:
                    fail('invalid_file_header')
                    break
                size = int(match[1])
                result.update(declared_bytes=size, declared_sha256=match[2].decode())
                if size > MAX_PLAIN_BYTES:
                    fail('plain_size_limit')
                    break
            elif line != prefix + expected:
                fail('unexpected_marker_order')
                break
            elif expected == b'EXEC':
                result['remote_exec_started'] = True
            elif expected == b'KMSG_DONE':
                result['kmsg_completed'] = True
        if not result['errors']:
            decoder = zlib.decompressobj(31)
            payload_start, at = offset, offset
            try:
                while at < len(raw):
                    chunk = raw[at:at + 16384]
                    at += len(chunk)
                    plain.extend(decoder.decompress(chunk, size + 1 - len(plain)))
                    if len(plain) > size:
                        fail('decoded_length_exceeds_declaration')
                        break
                    if decoder.eof:
                        payload_end = at - len(decoder.unused_data)
                        result['gzip_complete'] = True
                        result['gzip_stdout_offset'] = payload_start
                        result['gzip_bytes'] = payload_end - payload_start
                        result['gzip_sha256'] = hashlib.sha256(raw[payload_start:payload_end]).hexdigest()
                        if raw[payload_end:] != prefix + b'END\n':
                            fail('missing_end_or_trailing_bytes')
                        else:
                            result['frame_complete'] = True
                        break
                if not decoder.eof and not result['errors']:
                    fail('truncated_gzip')
            except zlib.error:
                fail('corrupt_gzip')
            if len(plain) != size:
                fail('plain_length_mismatch')
            result['plain_hash_matches'] = (len(plain) == size and
                hashlib.sha256(plain).hexdigest() == result['declared_sha256'])
            if not result['plain_hash_matches']:
                fail('plain_hash_mismatch')
    result.update(plain_bytes=len(plain), plain_sha256=hashlib.sha256(plain).hexdigest())
    result['integrity_passed'] = (result['frame_complete'] and result['gzip_complete']
                                  and result['plain_hash_matches'] and not result['errors'])
    return bytes(plain), result


def capture(observer, command, out, nonce, *, bounds=None):
    """Fixed eight-second production bound; bounds injection is host-test only."""
    if bounds is None:
        bounds = observer.Bounds(original_ns=DEADLINE_NS, observation_ns=DEADLINE_NS)
    transport = observer.observe(command, out, '', 'raw', bounds,
        stream_limits={'stdout': MAX_RAW_BYTES, 'stderr': MAX_STDERR_BYTES})
    raw = (out / 'stdout.bin').read_bytes()  # Observer retains at most cap + one byte.
    plain, decoded = decode(raw, nonce)
    passed = (transport['passed'] and transport['completed_before_original_cutoff']
              and decoded['integrity_passed'])
    errors = list(decoded['errors'])
    if transport['timed_out'] or transport['original_cutoff'] is not None:
        errors.append('original_deadline_not_met')
    if not transport['passed']:
        errors.append('transport_or_cleanup_failed')
    if transport['observer_error']:
        errors.append(transport['observer_error'])
    path = out / ('kmsg.log' if passed else 'kmsg.partial.log')
    path.write_bytes(plain)
    result = {
        'passed': passed, 'errors': errors, 'timed_out': transport['timed_out'],
        'returncode': transport['returncode'], 'transport_passed': transport['passed'],
        'completed_before_original_cutoff': transport['completed_before_original_cutoff'],
        'transport_result': str(out / 'result.json'),
        'raw_streams': {name: {'path': str(out / f'{name}.bin'),
            'bytes': transport['bytes'][name], 'sha256': transport['sha256'][name],
            'eof_observed': name in transport['eof_elapsed_ns'],
            'size_limit_exceeded': name in transport['limit_exceeded']}
            for name in ['stdout', 'stderr']},
        'plain_log': {'path': str(path), 'bytes': len(plain),
                      'sha256': hashlib.sha256(plain).hexdigest(), 'complete': passed},
        'decoded': decoded,
        'scope': 'Lossless selected-file transport integrity and observed host cleanup only; no native receipt or hardware acceptance.',
    }
    (out / 'capture.json').write_text(json.dumps(result, indent=2) + '\n')
    return result
