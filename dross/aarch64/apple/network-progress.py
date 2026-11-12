#!/usr/bin/env python3
"""Measure one private SSH file stream in a qualified read-only-FSD guest."""
import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import signal
import subprocess
import time

ORIGINAL_NS = 8_000_000_000
OBSERVATION_NS = 16_000_000_000
FIXTURE_BYTES = 128 * 1024
MAX_FILE_BYTES = 1024 * 1024 + 16384  # kmsg's bounded final read can cross 1 MiB.


@dataclass(frozen=True)
class Bounds:
    original_ns: int = ORIGINAL_NS
    observation_ns: int = OBSERVATION_NS
    term_ns: int = 2_000_000_000
    kill_ns: int = 1_000_000_000


@dataclass(frozen=True)
class Process:
    pid: int
    parent: int
    group: int
    state: str
    started: str

    @property
    def identity(self):
        return self.pid, self.started


def process_table():
    result = subprocess.run(
        ['ps', '-axo', 'pid=,ppid=,pgid=,stat=,lstart='],
        capture_output=True, text=True, check=True, timeout=.3,
    )
    rows = []
    for line in result.stdout.splitlines():
        fields = line.split(None, 4)
        if len(fields) == 5:
            rows.append(Process(*map(int, fields[:3]), fields[3], fields[4]))
    return rows


class Descendants:
    """Observe identities, never adopt an unknown orphan or signal a mixed group."""
    def __init__(self, root):
        self.root = root
        self.identities = set()
        self.root_identity = None
        self.initialized = False
        self.errors = []

    def observe(self, rows):
        if not self.initialized:
            self.initialized = True
            root = next((r for r in rows if r.pid == self.root), None)
            if root is not None:
                self.root_identity = root.identity
                self.identities.add(root.identity)
        live = {r.pid: r for r in rows if 'Z' not in r.state}
        owned = {pid for pid, started in self.identities
                 if pid in live and live[pid].started == started}
        while True:
            children = {r.pid for r in live.values() if r.parent in owned}
            if children <= owned:
                break
            owned.update(children)
        self.identities.update(live[pid].identity for pid in owned)

    def refresh(self):
        try:
            rows = process_table()
            self.observe(rows)
            return rows
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            self.initialized = True  # Never later adopt a potentially reused root PID.
            self.errors.append(type(error).__name__)
            return []

    def groups(self, rows):
        current = [r for r in rows if 'Z' not in r.state]
        candidates = {r.group for r in current if r.identity in self.identities}
        safe, refused = [], []
        for group in sorted(candidates):
            members = [r for r in current if r.group == group]
            if group <= 1 or group == os.getpgrp() or any(
                r.identity not in self.identities for r in members
            ):
                refused.append(group)
            else:
                safe.append(group)
        return safe, refused

    def stop(self, sig, elapsed_ns):
        rows = self.refresh()
        groups, refused = self.groups(rows)
        sent, errors = [], []
        for group in groups:
            try:
                os.killpg(group, sig)
                sent.append(group)
            except ProcessLookupError:
                pass
            except OSError as error:
                errors.append({'group': group, 'errno': error.errno})
        return {'elapsed_ns': elapsed_ns, 'signal': sig,
                'groups': sent, 'refused_groups': refused, 'errors': errors}


class Frame:
    """Lengths frame the payload; payload bytes can never impersonate a marker."""
    def __init__(self, nonce, kind):
        self.prefix = f'DROSS_PROGRESS_{nonce} '.encode()
        self.kind = kind
        self.pending = bytearray()
        self.markers = {}
        self.size = None
        self.expected_hash = None
        self.payload_bytes = 0
        self.payload_offset = None
        self.received_bytes = 0
        self.digest = hashlib.sha256()
        self.state = 'EXEC'
        self.errors = []

    def reject(self, error):
        self.errors.append(error)
        self.state = 'INVALID'
        self.pending.clear()

    def feed(self, data, elapsed_ns):
        if self.state == 'INVALID':
            return
        self.received_bytes += len(data)
        self.pending.extend(data)
        while self.pending:
            if self.state == 'PAYLOAD':
                count = min(len(self.pending), self.size - self.payload_bytes)
                self.digest.update(self.pending[:count])
                del self.pending[:count]
                self.payload_bytes += count
                if self.payload_bytes != self.size:
                    return
                self.markers['payload_complete'] = elapsed_ns
                self.state = 'END'
                continue
            if self.state == 'DONE':
                self.reject('trailing_stdout')
                return
            end = self.pending.find(b'\n')
            if end < 0:
                if len(self.pending) > 512:
                    self.reject('oversized_header')
                return
            line = bytes(self.pending[:end])
            del self.pending[:end + 1]
            if not line.startswith(self.prefix):
                self.reject('unexpected_header')
                return
            value = line[len(self.prefix):]
            expected = self.state.encode()
            if self.state == 'FILE':
                match = re.fullmatch(rb'FILE ([0-9]{1,8}) ([0-9a-f]{64})', value)
                if not match or int(match[1]) > MAX_FILE_BYTES:
                    self.reject('invalid_file_metadata')
                    return
                self.size, self.expected_hash = int(match[1]), match[2].decode()
                self.markers['file_size'] = elapsed_ns
                self.markers['file_sha256'] = elapsed_ns
                self.state = 'DATA'
            elif value == expected:
                self.markers[self.state.lower()] = elapsed_ns
                self.state = {
                    'EXEC': 'KMSG_DONE' if self.kind == 'kmsg' else 'FIXTURE_DONE',
                    'KMSG_DONE': 'FILE', 'FIXTURE_DONE': 'FILE',
                    'DATA': 'PAYLOAD', 'END': 'DONE',
                }[self.state]
                if self.state == 'PAYLOAD':
                    self.payload_offset = self.received_bytes - len(self.pending)
                if self.state == 'PAYLOAD' and self.size == 0:
                    self.markers['payload_complete'] = elapsed_ns
                    self.state = 'END'
            else:
                self.reject('unexpected_marker_order')
                return

    def result(self):
        digest = self.digest.hexdigest()
        fixture_matches = self.kind != 'fixture' or (
            self.size == FIXTURE_BYTES
            and self.expected_hash == hashlib.sha256(bytes(FIXTURE_BYTES)).hexdigest()
        )
        return {
            'markers_elapsed_ns': self.markers,
            'file_bytes': self.size, 'file_sha256': self.expected_hash,
            'payload_bytes': self.payload_bytes, 'payload_sha256': digest,
            'payload_stdout_offset': self.payload_offset,
            'payload_hash_matches': self.size is not None
                and self.payload_bytes == self.size and digest == self.expected_hash,
            'frame_complete': self.state == 'DONE' and not self.pending,
            'fixture_matches': fixture_matches, 'errors': self.errors,
        }


def remote_script(nonce, kind):
    """Fixed /tmp input; RAM backing requires the documented qualified cohort."""
    assert re.fullmatch('[0-9a-f]{32}', nonce) and kind in ('kmsg', 'fixture')
    prefix = f'DROSS_PROGRESS_{nonce}'
    produce = '/usr/bin/kmsg "$file"' if kind == 'kmsg' else (
        f'dd if=/dev/zero of="$file" bs=1024 count={FIXTURE_BYTES // 1024} 2>/dev/null'
    )
    done = 'KMSG_DONE' if kind == 'kmsg' else 'FIXTURE_DONE'
    return f'''umask 077
dir=/tmp/dross-network-progress-{nonce}
mkdir "$dir" || exit 71
file="$dir/payload"
trap 'rm -f "$file"; rmdir "$dir"' EXIT
printf '{prefix} EXEC\\n'
{produce} || exit 72
printf '{prefix} {done}\\n'
chmod 400 "$file" || exit 73
size=$(wc -c < "$file") || exit 74
size=$((size + 0))
sum=$(sha256sum "$file") || exit 75
sum=${{sum%% *}}
printf '{prefix} FILE %s %s\\n' "$size" "$sum"
printf '{prefix} DATA\\n'
cat "$file" || exit 76
printf '{prefix} END\\n'
'''


class StreamLimitExceeded(Exception):
    pass


def observe(command, out, nonce, kind, bounds=Bounds(), *, stream_limits=None):
    """Internal raw/Bounds API; public CLI remains framed kmsg/fixture at fixed8/16s."""
    if kind not in ('raw', 'kmsg', 'fixture'):
        raise ValueError('unsupported observation kind')
    if kind != 'raw' and not re.fullmatch('[0-9a-f]{32}', nonce or ''):
        raise ValueError('framed observation requires its private nonce')
    stream_limits = {} if stream_limits is None else dict(stream_limits)
    if any(name not in ('stdout', 'stderr') or type(limit) is not int or limit <= 0
           for name, limit in stream_limits.items()):
        raise ValueError('invalid stream limit')
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    files = {name: (out / f'{name}.bin').open('xb', buffering=0)
             for name in ('stdout', 'stderr')}
    start = time.monotonic_ns()
    try:
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 start_new_session=True)
    except BaseException:
        for file in files.values():
            file.close()
        raise
    tree = Descendants(child.pid)
    tree.refresh()
    selector = selectors.DefaultSelector()
    counts = {'stdout': 0, 'stderr': 0}
    digests = {name: hashlib.sha256() for name in counts}
    eof = {}
    chunks, stops = [], []
    frame = None if kind == 'raw' else Frame(nonce, kind)
    original = None
    completion = None
    timed_out = False
    phase = 'observation'
    phase_end = bounds.observation_ns
    next_tree = 250_000_000
    forced_close = []
    observer_error = None
    cleanup_errors = []
    limit_exceeded = []

    def capture(name, data, phase):
        observed = time.monotonic_ns() - start
        offset = counts[name]
        at = 0
        while at < len(data):
            written = files[name].write(data[at:])
            if written is None or written <= 0:
                raise OSError('raw capture write failed')
            at += written
        counts[name] += len(data)
        digests[name].update(data)
        chunks.append({'stream': name, 'elapsed_ns': observed, 'offset': offset,
                       'bytes': len(data), 'total_bytes': counts[name], 'phase': phase})
        if name == 'stdout' and frame is not None:
            frame.feed(data, observed)

    def read_ready(key, phase):
        try:
            limit = stream_limits.get(key.data)
            size = 65536 if limit is None else min(65536, limit + 1 - counts[key.data])
            data = os.read(key.fd, size)
        except BlockingIOError:
            return False
        if data:
            capture(key.data, data, phase)
            if limit is not None and counts[key.data] > limit:
                # Preserve the complete observed prefix, including one excess byte.
                # Stop reading this pipe before bounded error cleanup drains peers.
                limit_exceeded.append(key.data)
                forced_close.append(key.data)
                selector.unregister(key.fileobj)
                key.fileobj.close()
                raise StreamLimitExceeded(key.data)
            return True
        eof[key.data] = time.monotonic_ns() - start
        selector.unregister(key.fileobj)
        key.fileobj.close()
        return False

    def drain_until(deadline, phase):
        while selector.get_map() and time.monotonic_ns() < deadline:
            for key, _ in selector.select(min(.05, max(0, deadline - time.monotonic_ns()) / 1e9)):
                read_ready(key, phase)

    for name, pipe in [('stdout', child.stdout), ('stderr', child.stderr)]:
        os.set_blocking(pipe.fileno(), False)
        selector.register(pipe, selectors.EVENT_READ, name)
    try:
        while True:
            elapsed = time.monotonic_ns() - start
            if original is None and elapsed >= bounds.original_ns:
                original = {'scheduled_elapsed_ns': bounds.original_ns,
                            'observed_elapsed_ns': elapsed, 'bytes': dict(counts),
                            'payload_bytes': frame.payload_bytes if frame else None,
                            'markers_seen': sorted(frame.markers) if frame else [],
                            'returncode': child.poll(), 'streams_eof': sorted(eof)}
            if phase == 'observation' and child.poll() is not None and not selector.get_map():
                # A wrapper exiting does not exempt a still-observed descendant.
                live, _ = tree.groups(tree.refresh())
                if not live:
                    # Process-table checks consume the same observation budget.
                    completion = time.monotonic_ns() - start
                    timed_out = completion >= bounds.observation_ns
                    break
                phase = 'term_drain'
                phase_end = elapsed + bounds.term_ns
                stops.append(tree.stop(signal.SIGTERM, elapsed))
            elif elapsed >= phase_end:
                if phase == 'observation':
                    timed_out = True
                    phase = 'term_drain'
                    phase_end = elapsed + bounds.term_ns
                    stops.append(tree.stop(signal.SIGTERM, elapsed))
                elif phase == 'term_drain':
                    phase = 'kill_drain'
                    phase_end = elapsed + bounds.kill_ns
                    stops.append(tree.stop(signal.SIGKILL, elapsed))
                else:
                    # Final nonblocking drain below precedes closing unproven pipes.
                    for key in list(selector.get_map().values()):
                        for _ in range(64):
                            if not read_ready(key, phase):
                                break
                        if key.fd in selector.get_map():
                            forced_close.append(key.data)
                            selector.unregister(key.fileobj)
                            key.fileobj.close()
                    break
            if child.poll() is not None and not selector.get_map() and phase != 'observation':
                live, _ = tree.groups(tree.refresh())
                if not live:
                    completion = time.monotonic_ns() - start
                    break
            until = min(phase_end, bounds.original_ns if original is None else phase_end)
            timeout = min(.05, max(0, until - (time.monotonic_ns() - start)) / 1e9)
            for key, _ in selector.select(timeout):
                read_ready(key, phase)
            elapsed = time.monotonic_ns() - start
            if phase == 'observation' and elapsed >= next_tree and phase_end - elapsed > 350_000_000:
                tree.refresh()
                next_tree = elapsed + 250_000_000
    except BaseException as error:
        observer_error = type(error).__name__
        for sig, grace, label in [(signal.SIGTERM, bounds.term_ns, 'error_term_drain'),
                                  (signal.SIGKILL, bounds.kill_ns, 'error_kill_drain')]:
            try:
                stops.append(tree.stop(sig, time.monotonic_ns() - start))
                drain_until(time.monotonic_ns() + grace, label)
            except BaseException as cleanup_error:
                cleanup_errors.append(type(cleanup_error).__name__)
    finally:
        selector.close()
        for pipe in [child.stdout, child.stderr]:
            pipe.close()
        for file in files.values():
            file.close()
    final_rows = tree.refresh()
    alive = [r.pid for r in final_rows if r.identity in tree.identities and 'Z' not in r.state]
    _, refused = tree.groups(final_rows)
    result = {
        'command': command, 'start_monotonic_ns': start,
        'elapsed_ns': time.monotonic_ns() - start,
        'source_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'bounds_ns': vars(bounds), 'timed_out': timed_out,
        'observer_error': observer_error,
        'stream_limits': stream_limits, 'limit_exceeded': limit_exceeded,
        'cleanup_errors': cleanup_errors,
        'original_cutoff': original, 'completion_elapsed_ns': completion,
        'completed_before_original_cutoff': completion is not None
            and completion < bounds.original_ns and observer_error is None
            and not timed_out and child.poll() == 0 and set(eof) == set(counts),
        'returncode': child.poll(), 'bytes': counts,
        'sha256': {name: digest.hexdigest() for name, digest in digests.items()},
        'chunks': chunks, 'eof_elapsed_ns': eof, 'forced_pipe_close': forced_close,
        'first_stdout_byte_elapsed_ns': next((c['elapsed_ns'] for c in chunks if c['stream'] == 'stdout'), None),
        'stops': stops, 'observed_descendant_identities': sorted(tree.identities),
        'root_identity': tree.root_identity, 'refused_final_groups': refused,
        'remaining_observed_pids': alive, 'process_snapshot_errors': tree.errors,
        'process_scope': 'Only observed descendants with matching start identities; unknown or mixed groups are never signalled. A process orphaned before observation cannot be safely adopted.',
        'frame': frame.result() if frame else None,
        'validation_scope': ('Raw transport and observed-host-process cleanup only; no AWOT, file provenance or hardware validation.' if frame is None else 'Nonce-framed selected-file length/hash and transport checks; not hardware validation.'),
        'ram_admission': ('Raw mode creates no file and proves no backing storage; caller owns command/snapshot authority.' if frame is None else 'Not runtime-checked by this shell. Requires the source/pack-qualified read-only-FSD cohort whose Unix mount_root retains /tmp in RAM; writable-root or unreviewed guests are outside this tool scope.'),
        'remote_cleanup': (None if frame is None else 'Private shell EXIT trap; after a disconnect cleanup is not independently observed. Guest watchdog remains required.'),
        'packet_capture': 'Not performed. A bounded passive TCP22 trace can be correlated with these host timestamps.',
    }
    result['cleanup_verified'] = tree.root_identity is not None and bool(final_rows) \
        and not alive and not refused and not forced_close and set(eof) == set(counts)
    transport_passed = not timed_out and observer_error is None and result['returncode'] == 0 \
        and result['cleanup_verified'] \
        and set(eof) == set(counts) and not forced_close
    result['transport_passed'] = transport_passed
    result['passed'] = transport_passed and (frame is None or (
        result['frame']['frame_complete'] and result['frame']['payload_hash_matches']
        and result['frame']['fixture_matches'] and not result['frame']['errors']))
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        'Requires a source/pack-qualified read-only-FSD guest with RAM /tmp. '
        'This shell does not independently check the filesystem type.'))
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--kind', choices=('kmsg', 'fixture'), default='kmsg')
    args = parser.parse_args()
    out = args.out.resolve()
    if args.ticket <= 0 or out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('Use a positive active ticket and a new results directory.')
    nonce = secrets.token_hex(16)
    credentials = Path.home() / '.config/dross/apple-m2-20261110/aarch64'
    command = [
        'gpuq', '--on', 'hallow', 'run', str(args.ticket), '--',
        'ssh', '-vvv', '-E', str(out / 'ssh.debug.log'),
        '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=6',
        '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-o', 'AddKeysToAgent=no',
        '-o', 'ServerAliveInterval=2', '-o', 'ServerAliveCountMax=2',
        '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
        '-o', 'UserKnownHostsFile=' + str(credentials / 'known_hosts'),
        '-i', str(credentials / 'test-client'), 'root@192.168.0.206',
        remote_script(nonce, args.kind),
    ]
    result = observe(command, out, nonce, args.kind)
    print(json.dumps({'passed': result['passed'], 'timed_out': result['timed_out'],
                      'bytes': result['bytes'], 'original_cutoff_crossed':
                      result['original_cutoff'] is not None, 'result': str(out / 'result.json')}))
    raise SystemExit(0 if result['passed'] else 1)


if __name__ == '__main__':
    main()
