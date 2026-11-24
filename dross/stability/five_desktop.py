#!/usr/bin/env python3
"""Boot Five's desktop (the one desktop graph) and keep it, under the gpuq lease, until STOP or a normal end."""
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
# Five's desktop is the one desktop graph (rv64/build-graph.py --platform five). It is up when init's build line, the
# first frame, the launcher's list and its first app (the terminal) and the data disk are all in the log, and nothing
# failed on the way: a program without its fonts or a refused power request fails the run.
READY_MARKER = 'launcher: lists '
READY_REQUIRED = ['windowd: first frame on the display', READY_MARKER, 'launcher: started oscar-term', 'fsd: ext4 ready',
                  'powerd: powerd:']
READY_SECONDS = 120
# A session ends through powerd, from the launcher's Restart or Shut Down or a shell's reboot (`stop` sends one over
# SSH): init drains the graphics, finishes the disks and stops its services, then the board resets.
END_REQUESTED = re.compile(r'powerd: (Restart|Shut ?Down|Power ?off) requested', re.I)
END_DONE = 'init: all checks passed'
CLEANUP_REQUIRED = ['graphics shutdown: native applications, display and GPU drained',
                    'nvmed: stopped clean=1 quiescent=1 reclaimed=1', 'power: disks finished in ', END_DONE]
FAILURES = ['panic', 'kernel fault', 'rv64: user fault', 'checks FAILED', 'boot failure:', 'storage drain incomplete',
            'no fonts:', 'power request failed']
FULL_MODULES = {'unixd', 'unix-netd', 'pcid', 'nvmed', 'usbd', 'rv-net', 'audiod', 'fsd', 'serviced', 'powerd', 'gpud',
                'oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-settingsd', 'oscar-resourced',
                'init.conf', 'apps.conf', 'rootfs.tar', 'launcher-programs.pack'}
# Restarts one session follows before it stops, so a machine that keeps restarting doesn't hold the lease forever.
MAX_BOOTS = 20
ADDRESS = re.compile(r'netd: DHCP bound (\d+\.\d+\.\d+\.\d+)/')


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
    if any('test' in name or 'probe' in name or 'menu-input' in name or name == 'entropy.seed' for name in modules):
        raise ValueError('normal desktop must be seedless and contain no test, probe or input-injection module')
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
    """What the log lacks of a normal end, after powerd's last end request."""
    requests = list(END_REQUESTED.finditer(text))
    if not requests:
        return ['missing: powerd end request']
    ended = text[requests[-1].start():]
    return ['missing: '+m for m in CLEANUP_REQUIRED if m not in ended]


def request_end(out):
    """A shell's reboot over SSH, as a user would: powerd ends the session. The build's own client key (the image's
    root authorized_keys) is in the session's directory as ssh-client."""
    found = ADDRESS.findall(uart_text(out))
    key = out.parent/'ssh-client'
    if not found or not key.exists():
        raise RuntimeError('cannot request a normal end: '+('no DHCP address in the log' if not found else 'no ssh-client key'))
    command = ['ssh', '-i', str(key), '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', '-o', 'StrictHostKeyChecking=no',
               '-o', 'UserKnownHostsFile='+str(out.parent/'known_hosts'), 'root@'+found[-1], 'reboot']
    result = subprocess.run(command, capture_output=True, text=True, timeout=60)
    (out/'end-request.log').write_text(' '.join(command)+'\n'+result.stdout+result.stderr+f'exit {result.returncode}\n')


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
        required = ['DROSS_SOURCE_SHA='+manifest['source_commit_claimed'], *READY_REQUIRED]
        deadline = clock()+READY_SECONDS
        while True:
            text = uart_text(out)
            failures = [m for m in FAILURES if m in text]
            if failures: raise RuntimeError('desktop: '+'; '.join(failures))
            missing = [m for m in required if m not in text]
            if not missing: break
            if clock() >= deadline: raise RuntimeError('desktop readiness: '+'; '.join('missing: '+m for m in missing))
            if interrupted(): raise InterruptedError('stopped before readiness')
            console.drain(1)
        if check_lease(out): raise InterruptedError('yield requested before readiness')
        update(phase='ready', status='running', ready_unix=time.time(), heartbeat_unix=time.time())
        # Immutable startup receipt for the session's first boot (a restart's boot gets its own); result.json continues
        # to track custody and completion.
        receipt = out/('READY.json' if not (out/'READY.json').exists() else f'READY-boot-{state.get("boot", 1)}.json')
        save(receipt, {**state, 'receipt': 'READY', 'final_acceptance': False, 'loaded_ram': loaded})
        next_check = clock()+30
        while True:
            text = uart_text(out)
            failures = [m for m in FAILURES if m in text]
            if failures: raise RuntimeError('desktop: '+'; '.join(failures))
            ended = END_REQUESTED.search(text)
            if ended:
                update(stop_reason='native-restart' if ended.group(1).lower() == 'restart' else 'native-stop'); break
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
            if not END_REQUESTED.search(uart_text(out)):
                request_end(out)
            # The end may already be in the log (a user's Restart ends quickly): wait only for what isn't.
            if 'missing: '+END_DONE in cleanup_problems(uart_text(out)):
                console.until(END_DONE.encode(), 120)
            console.drain(2)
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
        boot_attempted = True
        for boot in range(1, MAX_BOOTS+1):
            update(phase='booting', boot=boot, stop_reason=None, normal_teardown_verified=False)
            backend.run(lambda console: session(console, manifest, out, state, update, interrupted, check_lease, clock))
            # A user's Restart (a shell's reboot, the launcher's Restart) restarts the machine: it comes back to the
            # firmware and boots the same image again, as a machine with a disk would. Anything else ends the session.
            if state.get('stop_reason') != 'native-restart' or interrupted() or clock() >= state['deadline_monotonic']:
                break
            update(phase='restarting')
            recovery = backend.recover(); save(out/f'restart-{boot}.json', recovery)
            if not all(recovery.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
                raise RuntimeError('stock U-Boot not verified after the restart')
            # Each boot's console, JTAG and server logs are created afresh: keep this boot's under its number.
            for log in [*out.glob('uart*'), *out.glob('recovery-*')]:
                log.rename(out/f'boot-{boot}-{log.name}')
        else:
            raise RuntimeError(f'{MAX_BOOTS} restarts in one session: stopping')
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
    if args.ssh_key:
        key = out/'ssh-client'
        key.write_bytes(args.ssh_key.read_bytes())
        key.chmod(0o600)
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
    launch.add_argument('--ssh-key', type=Path, help="the build's SSH client key, for stop's reboot (the image's root key)")
    halt = commands.add_parser('stop'); halt.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == 'start': start(args)
        else: stop(args.out)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr); return 1
    return 0


if __name__ == '__main__': sys.exit(main())
