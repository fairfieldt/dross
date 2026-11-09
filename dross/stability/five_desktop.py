#!/usr/bin/env python3
"""Stage a normal Five desktop and keep its existing controller custody until STOP."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import time

import controller_identity
import run_manifest

MAX_SECONDS = 20 * 60 * 60  # Leave four hours below the legacy 24-hour guard.
READY_MARKER = 'rv-desktop: native terminal ready; serial input enabled, Ctrl-D stops'
HALT = 'rv64: shutdown unavailable; halted (success)'
READY_REQUIRED = [READY_MARKER, 'rv-desktop: gpud serves Cedar PASS',
                  'rv-desktop: native terminal first frame acknowledged PASS', 'compositing through OpenGL']
CLEANUP_REQUIRED = ['gpud stopped its rings PASS', 'GEM driver ended Ok(0)',
    'rv-net: native controller and DMA reclamation PASS',
    'rv-usb: HID controller halted and all DMA reclaimed PASS',
    'files stopped, fsd Ok(0), nvmed Ok(0)', 'NVMe PCI stop Ok(())',
    'desktop account charge 0', 'launcher: owned session children reaped PASS',
    'rv-audio: HDA stopped, all DMA reclaimed PASS',
    'nvmed: stopped clean=1 quiescent=1 reclaimed=1', 'Unix server stopped',
    'compositor, terminal and surface reclamation PASS', HALT]
FAILURES = ['panic', 'kernel fault', 'rv64: user fault', 'checks FAILED', 'halted (failure)', 'recovery hold:',
            'u-prof build=', 'qstage build=']
FULL_MODULES = {'init', 'gpud', 'unixd', 'unix-netd', 'serviced', 'rv-net', 'nvmed', 'fsd',
    'rootfs.tar', 'apps.conf', 'oscar-windowd-gl', 'oscar-terminal', 'oscar-launcher',
    'oscar-term', 'unix-terminal-bridge', 'oscar-doom', 'oscar-quakegl', 'oscar-quake-wgpu',
    'oscar-quake-session', 'oscar-quakeserver', 'oscar-wgpu-service', 'quake-assets',
    'oscar-scrawl', 'oscar-notepad', 'oscar-webb3', 'oscar-chat-gui', 'oscar-controls',
    'oscar-six', 'six-run', 'oscar-python'}


def save(path, value):
    temp = path.with_name(path.name+'.tmp')
    temp.write_text(json.dumps(value, indent=2)+'\n'); temp.replace(path)


def validate(manifest):
    if manifest['target'] != 'five' or manifest['profile'] != 'five-desktop':
        raise ValueError('requires the five-desktop profile')
    if type(manifest['duration_seconds']) is not int or not 1 <= manifest['duration_seconds'] <= MAX_SECONDS:
        raise ValueError('Five desktop lifetime must be between 1 and 72000 seconds')
    if manifest.get('options'):
        raise ValueError('five-desktop has fixed readiness and teardown checks; no options')


def normal_bundle(bundle):
    """Called after the existing loader's structural/seedless validation."""
    modules = {}
    for index in range(struct.unpack_from('<Q', bundle, 8)[0]):
        at = 16 + index * 80
        name = bundle[at:at+64].split(b'\0', 1)[0].decode('ascii')
        offset, size = struct.unpack_from('<QQ', bundle, at+64)
        modules[name] = {'offset': offset, 'bytes': size,
                         'sha256': hashlib.sha256(bundle[offset:offset+size]).hexdigest()}
    if not FULL_MODULES.issubset(modules):
        raise ValueError('normal full desktop modules missing: '+', '.join(sorted(FULL_MODULES-modules.keys())))
    if any('test' in name or 'probe' in name or name == 'entropy.seed' for name in modules):
        raise ValueError('normal desktop must be seedless and contain no test/seat/probe module')
    return modules


def lease(out):
    ticket = int(os.environ['GPUQ_TICKET'])
    reply = subprocess.run(['gpuq', '--on', 'five', '--json', 'status', str(ticket)],
                           check=True, capture_output=True, text=True, timeout=30)
    state = json.loads(reply.stdout)
    save(out/'lease-heartbeat.json', state)
    own = state.get('you') or {}
    if own.get('id') != ticket or own.get('state') != 'running':
        raise RuntimeError('cannot verify current Five lease')
    expected = json.loads((out/'controller.json').read_text())['identity']
    if controller_identity.inspect('five') != expected:
        raise RuntimeError('registered Five controller changed')
    return bool(own.get('yield_requested'))


def uart_text(out):
    return (out/'uart.log').read_text(errors='replace')


def cleanup_problems(text):
    problems = ['missing: '+m for m in CLEANUP_REQUIRED if m not in text]
    if not re.search(r'launcher owned-child stop send (?:Ok\(\(\)\)|Err\(PeerClosed\)), ack Ok\(\(8, 0\)\), exit Ok\(0\)', text):
        problems.append('missing: launcher owned-child acknowledgement and exit')
    return problems


def verify_loaded(manifest, out):
    loaded = json.loads((out/'loaded-ram.json').read_text())
    for entry, label, address in zip(manifest['artifacts'], ('Image', 'initrd'), (0x84000000, 0x90000000)):
        if loaded.get(label) != {'address': address, 'bytes': entry['size'], 'sha256': entry['sha256']}:
            raise RuntimeError('loaded RAM SHA-256 receipt mismatch: '+label)
    return loaded


def session(console, manifest, out, state, update, interrupted, check_lease, clock):
    problem = None
    try:
        loaded = verify_loaded(manifest, out)
        text = uart_text(out)
        required = ['rv-desktop: build '+manifest['source_commit_claimed'], *READY_REQUIRED]
        problems = ['missing: '+m for m in required if m not in text] + [m for m in FAILURES if m in text]
        if problems: raise RuntimeError('desktop readiness: '+'; '.join(problems))
        if interrupted(): raise InterruptedError('stopped before readiness')
        if check_lease(out): raise InterruptedError('yield requested before readiness')
        update(phase='ready', status='running', ready_unix=time.time(), heartbeat_unix=time.time())
        # Immutable startup receipt; result.json continues to track custody and completion.
        save(out/'READY.json', {**state, 'receipt': 'READY', 'final_acceptance': False, 'loaded_ram': loaded})
        next_check = clock()+30
        while True:
            text = uart_text(out)
            failures = [m for m in FAILURES if m in text]
            if failures: raise RuntimeError('desktop UART: '+'; '.join(failures))
            if HALT in text: update(stop_reason='native-stop'); break
            if interrupted(): update(stop_reason='explicit-stop'); break
            if clock() >= state['deadline_monotonic']: update(stop_reason='lifetime'); break
            if clock() >= next_check:
                if check_lease(out):
                    update(stop_reason='yield-requested')
                    raise InterruptedError('gpuq yield requested')
                next_check = clock()+30
            console.drain(1)
            update(heartbeat_unix=time.time())
    except BaseException as error:
        problem = error
    finally:
        update(phase='normal-stop', status='stopping')
        try:
            if HALT not in uart_text(out):
                console.write(b'\x04')
                console.until(HALT.encode(), 60)
            console.drain(1)
            problems = cleanup_problems(uart_text(out))
            update(teardown_problems=problems, normal_teardown_verified=not problems)
            if problems: raise RuntimeError('normal desktop teardown: '+'; '.join(problems))
        except BaseException as error:
            update(teardown_error=repr(error), normal_teardown_verified=False)
            if problem is None: problem = error
    if problem is not None: raise problem
    return b''  # run-unmatched appends the typed-session result to its boot bytes.


def execute(manifest, out, backend, interrupted=lambda: False, check_lease=lease, clock=time.monotonic):
    validate(manifest)
    state = {'target': 'five', 'profile': 'five-desktop', 'status': 'running',
             'source_commit_claimed': manifest['source_commit_claimed'], 'hardware_verified': False,
             'safe_to_release': False, 'normal_teardown_verified': False, 'restoration_verified': False,
             'started_unix': time.time(), 'deadline_monotonic': clock()+manifest['duration_seconds'],
             'expected_finish_unix': time.time()+manifest['duration_seconds'],
             'pid': os.getpid(), 'stop_path': str(out.parent/'STOP')}
    def update(**kwargs):
        state.update(kwargs); save(out/'result.json', state)
    update(phase='baseline')
    started = boot_attempted = False; problem = None
    try:
        if interrupted(): raise InterruptedError('stopped before hardware access')
        started = True
        baseline = backend.baseline(); save(out/'baseline.json', baseline)
        if not all(baseline.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
            raise RuntimeError('initial board identity not verified')
        if interrupted(): raise InterruptedError('stopped before boot')
        if check_lease(out): raise InterruptedError('yield requested before boot')
        update(phase='booting'); boot_attempted = True
        backend.run(lambda console: session(console, manifest, out, state, update, interrupted, check_lease, clock))
    except BaseException as error:
        problem = error; update(error=repr(error))
    finally:
        try:
            if started:
                update(phase='powered-warm-reset')
                recovery = backend.recover(); save(out/'recovery.json', recovery)
                if not all(recovery.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
                    raise RuntimeError('stock U-Boot recovery not verified')
            update(restoration_verified=True,
                   safe_to_release=not boot_attempted or state['normal_teardown_verified'])
        except BaseException as error:
            update(recovery_error=repr(error), safe_to_release=False)
        update(phase='finished', status='pass' if problem is None and state['safe_to_release'] else 'fail', finished_unix=time.time())
    return state


def start(args):
    out = args.out.resolve()
    if 'target' in out.parts: raise ValueError('results must be outside target')
    manifest = run_manifest.prepare('five', args.source, 'five-desktop', args.seconds, [args.kernel, args.bundle])
    validate(manifest)
    identity = controller_identity.inspect('five')
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    save(out/'prepared.json', manifest)
    save(out/'controller.json', identity)
    command = [sys.executable, str(Path(__file__).with_name('run_prepared.py')),
               '--manifest', str(out/'prepared.json'), '--out', str(out/'run')]
    if sys.platform == 'darwin': command = ['caffeinate', '-is', *command]
    with (out/'supervisor.log').open('xb') as log:
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                                 start_new_session=True)
    save(out/'launch.json', {'pid': child.pid, 'command': command})
    print('Controller started. Readiness: '+str(out/'run/READY.json'))
    print('Stop: '+shlex_command([sys.executable, str(Path(__file__).resolve()), 'stop', '--out', str(out)]))


def shlex_command(command):
    import shlex
    return shlex.join(command)


def stop(out):
    out = out.resolve(); manifest = json.loads((out/'prepared.json').read_text()); validate(manifest)
    identity = controller_identity.inspect('five')
    if json.loads((out/'controller.json').read_text()) != identity:
        raise ValueError('desktop belongs to another controller')
    (out/'STOP').touch()
    print('STOP recorded. Wait for verified release or queued cancellation before reusing Five.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    launch = commands.add_parser('start')
    launch.add_argument('--kernel', required=True); launch.add_argument('--bundle', required=True)
    launch.add_argument('--source', required=True); launch.add_argument('--seconds', type=int, default=43200)
    launch.add_argument('--out', type=Path, required=True)
    halt = commands.add_parser('stop'); halt.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == 'start': start(args)
        else: stop(args.out)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr); return 1
    return 0


if __name__ == '__main__': sys.exit(main())
