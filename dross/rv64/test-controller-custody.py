#!/usr/bin/env python3
"""Exercise failure custody using unmatched-board's real, isolated lock namespace."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


def wait(predicate, seconds=8):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return
        time.sleep(.05)
    raise TimeoutError('custody assertion; preserve evidence')


def locked(path):
    fd = os.open(path, os.O_CREAT | os.O_RDWR, 0o600)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        return False
    finally:
        os.close(fd)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--guard', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    args.out.mkdir(parents=True, mode=0o700, exist_ok=False)
    wrapper = Path(__file__).with_name('controller-custody.py').resolve()
    results = []
    for name, child in [('injected-exception', 'raise RuntimeError("injected controller failure")'), ('missing-proof', 'pass')]:
        out = args.out / name
        out.mkdir()
        env = dict(os.environ, UNMATCHED_BOARD_LOCK=str(out / 'board.lock'), UNMATCHED_BOARD_QUEUE=str(out / 'queue'),
                   UNMATCHED_BOARD_GATE=str(out / 'unused-gate'), UNMATCHED_BOARD_LOG=str(out / 'usage.jsonl'))
        command = [str(args.guard), 'run', '--name', name, '--class', 'normal', '--seconds', '30', '--', sys.executable,
                   str(wrapper), '--out', str(out / 'custody'), '--safe-state', str(out / 'safe.json'), '--', sys.executable, '-c', child]
        with (out / 'run.log').open('xb') as log:
            guard = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT)
            state = out / 'custody/STATE.json'
            wait(lambda: state.exists() and json.loads(state.read_text()).get('phase') == 'held-after-controller-exit')
            owner = json.loads(state.read_text())['pid']
            assert guard.poll() is None and locked(out / 'board.lock')
            acquired = out / 'contender-acquired'
            contender = subprocess.Popen([str(args.guard), 'run', '--name', 'contender', '--class', 'normal', '--seconds', '10', '--',
                                          sys.executable, '-c', f'from pathlib import Path;Path({str(acquired)!r}).touch()'], env=env, stdout=log, stderr=subprocess.STDOUT)
            time.sleep(.4)
            assert contender.poll() is None and not acquired.exists()
            contender.terminate()
            contender.wait(timeout=3)
            os.kill(owner, signal.SIGTERM)
            time.sleep(.3)
            assert guard.poll() is None and locked(out / 'board.lock')
            (out / 'custody/RELEASE.json').write_text('{"release_safe":true}\n')
            time.sleep(.3)
            assert guard.poll() is None and locked(out / 'board.lock')
            evidence = out / 'no-hardware-fixture.txt'
            evidence.write_text('Isolated host locking test; no hardware access or physical recovery claim.\n')
            proof = {'release_safe': True, 'basis': 'stock-bootloader', 'evidence': str(evidence),
                     'evidence_sha256': hashlib.sha256(evidence.read_bytes()).hexdigest()}
            temporary = out / 'proof.tmp'
            temporary.write_text(json.dumps(proof))
            temporary.replace(out / 'custody/RELEASE.json')
            assert guard.wait(timeout=5) == 0
            assert not locked(out / 'board.lock')
        results.append({'case': name, 'held_real_guard_after_child_exit': True, 'contender_blocked': True,
                        'signal_did_not_release': True, 'invalid_proof_did_not_release': True, 'released_only_after_explicit_proof': True})
    out = args.out / 'normal-halt'
    out.mkdir()
    safe = out / 'safe.json'
    env = dict(os.environ, UNMATCHED_BOARD_LOCK=str(out / 'board.lock'), UNMATCHED_BOARD_QUEUE=str(out / 'queue'),
               UNMATCHED_BOARD_GATE=str(out / 'unused-gate'), UNMATCHED_BOARD_LOG=str(out / 'usage.jsonl'))
    # JSON is passed as data, avoiding shell interpolation or a fabricated guest.
    child = 'from pathlib import Path;import os,json;Path(' + repr(str(safe)) + ').write_text(json.dumps(dict(release_safe=True,phase="halted",pid=os.getpid())))'
    command = [str(args.guard), 'run', '--name', 'normal', '--seconds', '30', '--', sys.executable, str(wrapper), '--out', str(out / 'custody'),
               '--safe-state', str(safe), '--', sys.executable, '-c', child]
    with (out / 'run.log').open('xb') as log:
        assert subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=10).returncode == 0
    assert not locked(out / 'board.lock')
    results.append({'case': 'normal-halt', 'normal_zero_exit_and_safe_state_released': True})
    (args.out / 'RESULT.json').write_text(json.dumps({'pass': True, 'real_guard': str(args.guard), 'isolated_namespace': True,
                                                   'physical_hardware_access': False, 'cases': results}, indent=2) + '\n')
    print(json.dumps(results))


if __name__ == '__main__':
    main()
