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
stage() {{
    IFS=' ' read -r up idle < /proc/uptime || return 78
    printf '{prefix} STAGE %s %s\\n' "$1" "$up" >&2
}}
stage EXEC || exit 78
printf '{prefix} EXEC\n'
/usr/bin/kmsg "$file" || exit 72
stage SNAPSHOT_DONE || exit 78
printf '{prefix} KMSG_DONE\n'
$b chmod 400 "$file" || exit 73
size=$($b wc -c < "$file") || exit 74
size=$((size + 0))
[ "$size" -le {MAX_PLAIN_BYTES} ] || exit 75
sum=$($b sha256sum "$file") || exit 76
sum=${{sum%% *}}
stage HASH_DONE || exit 78
printf '{prefix} FILE %s %s\n' "$size" "$sum"
printf '{prefix} GZIP\n'
stage GZIP_BEGIN || exit 78
$b gzip -c "$file" || exit 77
stage GZIP_DONE || exit 78
printf '{prefix} END\n'
stage END || exit 78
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


SSH_EVENTS = (
    (b'Connecting to ', 'tcp_connect_started'),
    (b'Connection established.', 'tcp_connected'),
    (b'SSH2_MSG_KEXINIT sent', 'kexinit_sent'),
    (b'SSH2_MSG_KEXINIT received', 'kexinit_received'),
    (b'expecting SSH2_MSG_KEX_ECDH_REPLY', 'waiting_kex_reply'),
    (b'SSH2_MSG_KEX_ECDH_REPLY received', 'kex_reply_received'),
    (b'SSH2_MSG_NEWKEYS received', 'newkeys_received'),
    (b'SSH2_MSG_SERVICE_ACCEPT received', 'service_accept_received'),
    (b'Authenticated to ', 'authenticated'),
    (b'channel 0: request exec confirm 1', 'exec_requested'),
    (b'channel 0: rcvd eof', 'channel_eof_received'),
    (b'Exit status ', 'exit_status_observed'),
)
GUEST_STAGES = ('EXEC', 'SNAPSHOT_DONE', 'HASH_DONE', 'GZIP_BEGIN', 'GZIP_DONE', 'END')


def timing(stdout, stderr, nonce, observed, decoded):
    """Read-observed milestones, never inferred wire/guest emission timestamps."""
    events, errors = [], []
    streams = {stream: [c for c in observed['chunks'] if c['stream'] == stream]
               for stream in ('stdout', 'stderr')}
    positions = dict(stdout=0, stderr=0)
    def event(stream, end, name, **extra):
        # Per-stream line ends are monotonic; visit each chunk at most once.
        chunks = streams[stream]
        at = positions[stream]
        while at < len(chunks) and chunks[at]['offset'] + chunks[at]['bytes'] < end:
            at += 1
        positions[stream] = at
        chunk = chunks[at] if at < len(chunks) and chunks[at]['offset'] < end else None
        events.append(dict(stream=stream, end_offset=end, event=name,
                           host_observed_elapsed_ns=chunk['elapsed_ns'] if chunk else None,
                           phase=chunk['phase'] if chunk else None, **extra))
    offset, guest_previous, guest_seen = 0, None, []
    marker = f'DROSS_KMSG_{nonce} STAGE '.encode()
    for line in stderr.splitlines(keepends=True):
        offset += len(line)
        if not line.endswith(b'\n'):
            continue
        for pattern, name in SSH_EVENTS:
            if pattern in line and (line.startswith(b'debug') or line.startswith(b'Authenticated')):
                event('stderr', offset, 'ssh_' + name)
                break
        if line.startswith(marker):
            match = re.fullmatch(re.escape(marker) + rb'([A-Z_]+) ([0-9]{1,12})\.([0-9]{2})\n', line)
            if not match or match[1].decode() not in GUEST_STAGES:
                errors.append('invalid_guest_stage_line')
                continue
            stage = match[1].decode()
            stamp = int(match[2]) * 1_000_000_000 + int(match[3]) * 10_000_000
            if guest_previous is not None and stamp < guest_previous:
                errors.append('guest_uptime_regression')
            if len(guest_seen) >= len(GUEST_STAGES) or stage != GUEST_STAGES[len(guest_seen)]:
                errors.append('guest_stage_order')
            guest_seen.append(stage)
            guest_previous = stamp
            event('stderr', offset, 'guest_' + stage.lower(), guest_uptime_ns=stamp)
    offset, body_start = 0, None
    prefix = f'DROSS_KMSG_{nonce} '.encode()
    for name in [b'EXEC', b'KMSG_DONE', b'FILE', b'GZIP']:
        end = stdout.find(b'\n', offset, offset + 513)
        if end < 0:
            break
        line = stdout[offset:end]
        if not (line.startswith(prefix + b'FILE ') if name == b'FILE' else line == prefix + name):
            break
        offset = end + 1
        event('stdout', offset, 'stdout_' + name.decode().lower())
        if name == b'GZIP':
            body_start = offset
    body_end = (decoded['gzip_stdout_offset'] + decoded['gzip_bytes']
                if decoded.get('gzip_complete') else len(stdout))
    body_chunks = []
    if body_start is not None:
        for chunk in observed['chunks']:
            if chunk['stream'] != 'stdout':
                continue
            count = max(0, min(chunk['offset'] + chunk['bytes'], body_end)
                        - max(chunk['offset'], body_start))
            if count:
                body_chunks.append({'host_observed_elapsed_ns': chunk['elapsed_ns'],
                                    'bytes': count, 'phase': chunk['phase']})
    events.sort(key=lambda e: e['host_observed_elapsed_ns'] if e['host_observed_elapsed_ns'] is not None else -1)
    last = body_chunks[-1]['host_observed_elapsed_ns'] if body_chunks else None
    cutoff = observed['bounds_ns']['observation_ns']
    return {
        'events': events, 'guest_stages_received': guest_seen,
        'guest_timing_errors': sorted(set(errors)),
        'guest_timing_complete': guest_seen == list(GUEST_STAGES) and not errors
            and all(e['host_observed_elapsed_ns'] is not None for e in events
                    if e['event'].startswith('guest_')),
        'gzip_stdout_chunks': body_chunks,
        'gzip_bytes_observed': sum(c['bytes'] for c in body_chunks),
        'last_gzip_read_to_cutoff_ns': max(0, cutoff - last) if last is not None else None,
        'last_ssh_event': next((e['event'] for e in reversed(events) if e['event'].startswith('ssh_')), None),
        'scope': 'Host times are completed pipe-read observations on the original observer clock, including wrapper delay. Guest /proc/uptime is a separate Unix monotonic clock rounded to 10ms; no clock synchronization or wire timing is claimed. Missing milestones do not identify packet loss, scheduling, CPU or backpressure cause. Diagnostics never promote a failed capture.',
    }


def capture(observer, command, out, nonce, *, bounds=None):
    """Fixed eight-second production bound; bounds injection is host-test only."""
    if bounds is None:
        bounds = observer.Bounds(original_ns=DEADLINE_NS, observation_ns=DEADLINE_NS)
    transport = observer.observe(command, out, '', 'raw', bounds,
        stream_limits={'stdout': MAX_RAW_BYTES, 'stderr': MAX_STDERR_BYTES})
    raw = (out / 'stdout.bin').read_bytes()  # Observer retains at most cap + one byte.
    plain, decoded = decode(raw, nonce)
    diagnostics = timing(raw, (out / 'stderr.bin').read_bytes(), nonce, transport, decoded)
    passed = (transport['passed'] and transport['completed_before_original_cutoff']
              and decoded['integrity_passed'] and diagnostics['guest_timing_complete'])
    errors = list(decoded['errors'])
    if not diagnostics['guest_timing_complete']:
        errors.append('guest_timing_incomplete_or_invalid')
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
        'timing': diagnostics,
        'scope': 'Lossless selected-file transport integrity and observed host cleanup only; no native receipt or hardware acceptance.',
    }
    (out / 'capture.json').write_text(json.dumps(result, indent=2) + '\n')
    return result
