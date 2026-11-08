#!/usr/bin/env python3
"""Keep the enclosing board lock until a controller or recovery proves it safe."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import time


def read_json(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return {}


def release_proved(path):
    proof = read_json(path)
    if proof.get('release_safe') is not True:
        return False
    evidence = proof.get('evidence')
    if proof.get('basis') not in ('normal-halt', 'stock-bootloader') or not evidence:
        return False
    try:
        digest = hashlib.sha256(Path(evidence).read_bytes()).hexdigest()
    except OSError:
        return False
    return digest == proof.get('evidence_sha256')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--safe-state', type=Path, required=True)
    parser.add_argument('--recovery-script', type=Path)
    parser.add_argument('--recovery-sha256')
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ['--'] else args.command
    if not command or bool(args.recovery_script) != bool(args.recovery_sha256):
        parser.error('provide a controller command and a complete recovery pin')
    args.out.mkdir(parents=True, mode=0o700, exist_ok=False)
    state = {'pid': os.getpid(), 'command': command, 'phase': 'starting', 'release_safe': False}
    child = None
    launched_ns = time.time_ns()
    recovery_done = False

    def save():
        state['heartbeat_ns'] = time.time_ns()
        temporary = args.out / 'STATE.tmp'
        temporary.write_text(json.dumps(state, indent=2) + '\n')
        temporary.replace(args.out / 'STATE.json')

    def signal_received(number, _frame):
        # An outer SIGKILL/expired board guard cannot be caught. Use a long
        # board guard and the controller's own bounded STOP/recovery protocol.
        state['signal'] = number
        print('CUSTODY: signal received; use the controller STOP/recovery path', flush=True)

    signal.signal(signal.SIGTERM, signal_received)
    signal.signal(signal.SIGINT, signal_received)
    try:
        child = subprocess.Popen(command)
        state.update(child_pid=child.pid, phase='controller-running')
    except BaseException as error:
        state.update(phase='held-after-controller-launch-failure', error=repr(error))
    while True:
        try:
            code = child.poll() if child else None
            if child and code == 0:
                safe = read_json(args.safe_state)
                if (safe.get('release_safe') is True and safe.get('phase') == 'halted'
                        and safe.get('pid') == child.pid and args.safe_state.stat().st_mtime_ns >= launched_ns):
                    state.update(phase='normal-halt-proved', release_safe=True, controller_exit=code)
                    save()
                    return 0
            if child and code is not None:
                state.update(phase='held-after-controller-exit', controller_exit=code)
            if (args.out / 'RECOVER').exists() and not recovery_done and (child is None or code is not None):
                recovery_done = True
                if not args.recovery_script:
                    raise RuntimeError('no recovery script was pinned')
                actual = hashlib.sha256(args.recovery_script.read_bytes()).hexdigest()
                if actual != args.recovery_sha256:
                    raise RuntimeError('recovery script SHA mismatch')
                state['phase'] = 'approved-recovery-running'
                save()
                with (args.out / 'recovery.log').open('xb') as log:
                    recovery = subprocess.run(['python3', str(args.recovery_script)], stdout=log, stderr=subprocess.STDOUT)
                state.update(phase='held-after-recovery', recovery_exit=recovery.returncode)
            if (child is None or code is not None) and release_proved(args.out / 'RELEASE.json'):
                state.update(phase='operator-recovery-proof', release_safe=True)
                save()
                return 0
            save()
        except BaseException as error:
            # A failed controller, malformed proof or failed recovery must not
            # unwind through unmatched-board and silently release its lock.
            state.update(phase='held-after-error', error=repr(error))
            print('CUSTODY HOLD: ' + repr(error), flush=True)
        time.sleep(.2)


if __name__ == '__main__':
    raise SystemExit(main())
