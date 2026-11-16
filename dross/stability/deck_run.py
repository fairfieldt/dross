#!/usr/bin/env python3
"""Finite Deck boot controller. Run only under gpuq and /tmp/deck.lock."""
import base64
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import signal
import subprocess
import sys
import time
from ownership import hold_unsafe
import run_manifest

HERE = Path(__file__).resolve().parent
STEAMOS = ['ssh', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-oConnectTimeout=6',
           '-oHostKeyAlias=192.168.0.94', 'deck@192.168.0.206']
NATIVE = ['ssh', '-F', '/dev/null', '-oIdentityAgent=none', '-oIdentitiesOnly=yes',
          '-oStrictHostKeyChecking=yes', '-oBatchMode=yes', '-oConnectTimeout=3',
          '-oUserKnownHostsFile='+str(Path.home()/'.config/dross/deck-ssh/known_hosts'),
          '-i', str(Path.home()/'.config/dross/deck-ssh/client'), '-p', '22', 'root@192.168.0.206']


def save(path, value):
    tmp = path.with_suffix('.tmp')
    tmp.write_text(json.dumps(value, indent=2)+'\n')
    tmp.replace(path)


def remote_program():
    inv = base64.b64encode((HERE/'deck_inventory.py').read_bytes()).decode()
    remote = base64.b64encode((HERE/'deck_remote.py').read_bytes()).decode()
    return ("import base64;g={'__name__':'deck_inventory'};"
            f"exec(compile(base64.b64decode({inv!r}),'deck_inventory.py','exec'),g);"
            "h={'__name__':'__main__','inventory':g['inventory'],'mounts':g['mounts']};"
            f"exec(compile(base64.b64decode({remote!r}),'deck_remote.py','exec'),h)")


class RemoteUncertain(RuntimeError):
    pass


class Backend:
    def __init__(self, out, native_probe=True):
        self.out = out
        self.native_probe = native_probe
    def action(self, action, config, image=None):
        script = shlex.join(['sudo', '-n', 'python3', '-c', remote_program(), action, json.dumps(config, separators=(',', ':'))])
        with (self.out/(action+'.stderr')).open('ab') as errors:
            if image and run_manifest.remote(image):
                with (self.out/'artifact-producer.stderr').open('ab') as producer_errors:
                    producer = subprocess.Popen(run_manifest.fetch_command(image), stdout=subprocess.PIPE, stderr=producer_errors)
                    try:
                        r = subprocess.run(STEAMOS+[script], stdin=producer.stdout, stdout=subprocess.PIPE, stderr=errors, timeout=240)
                        producer.stdout.close()
                        producer_code = producer.wait(timeout=15)
                        if r.returncode == 255: raise RemoteUncertain('stage SSH disconnected; state is unknown')
                        if producer_code != 0: raise RuntimeError('artifact producer failed')
                    finally:
                        if producer.stdout and not producer.stdout.closed: producer.stdout.close()
                        if producer.poll() is None: producer.kill(); producer.wait()
            elif image:
                with Path(image).open('rb') as stream:
                    r = subprocess.run(STEAMOS+[script], stdin=stream, stdout=subprocess.PIPE, stderr=errors, timeout=240)
            else:
                r = subprocess.run(STEAMOS+[script], stdout=subprocess.PIPE, stderr=errors, timeout=180)
        (self.out/(action+'.stdout')).write_bytes(r.stdout)
        if r.returncode == 255: raise RemoteUncertain(action+' SSH disconnected; state is unknown')
        if r.returncode: raise RuntimeError(action+' failed; see '+action+'.stderr')
        return json.loads(r.stdout)
    def power_cycle(self):
        # The charger's plug: AC attach starts a Deck after a clean shutdown (deck/README.md).
        return plug_cycle('computer2poweroff', 'computer2poweron', 15, self.out)

    def reboot(self):
        try:
            r = subprocess.run(STEAMOS+['sudo -n systemctl reboot'], capture_output=True, timeout=12)
            (self.out/'reboot.log').write_bytes(r.stdout+r.stderr)
            return {'exit_code': r.returncode, 'ambiguous': r.returncode != 0}
        except subprocess.TimeoutExpired:
            return {'timeout': True, 'ambiguous': True}
    def observe(self, before_id, source, seconds, interrupted, steamos_entry=None):
        deadline = time.monotonic()+seconds
        native = False; native_source = None; probe = 0; last_old = False; failures = set(); native_attempts = 0
        armed_reboot = None
        while time.monotonic() < deadline:
            try:
                if not self.native_probe or interrupted(): raise InterruptedError('skip native probes')
                native_attempts += 1
                r = subprocess.run(NATIVE+['printf "DROSS_NONCE_%s\\n" "$((334+5))"; cat /etc/dross-build.json; /usr/bin/logdump'], capture_output=True, timeout=min(8, max(.001, deadline-time.monotonic())))
                if r.returncode == 0 and b'DROSS_NONCE_339' in r.stdout:
                    (self.out/f'native-{probe}.log').write_bytes(r.stdout+r.stderr)
                    output = r.stdout.decode(errors='replace')
                    failures.update(x for x in ('panic on cpu', 'kernel fault', 'checks FAILED', 'BadElf') if x in output)
                    lines = output.splitlines()
                    try: native_source = json.JSONDecoder().raw_decode('\n'.join(lines[1:]).lstrip())[0].get('source_sha')
                    except (ValueError, IndexError, AttributeError): native_source = None
                    native = True
                    # Another Dross whose loader armed BootNext back to this SteamOS (the SD desktop, booted by
                    # firmware ahead of SteamOS): one forced reboot returns there. results/deck-bootorder-20261109/.
                    armed = re.search(r'boot-return-v1 [0-9a-f]{32} ([0-9A-F]{4}) ([0-9A-F]{4}) armed', output)
                    if armed_reboot is None and native_source != source and armed and steamos_entry and armed.group(2) == steamos_entry.upper():
                        armed_reboot = {'dross_entry': armed.group(1), 'steamos_entry': armed.group(2), 'native_source': native_source}
                        try: subprocess.run(NATIVE+['busybox reboot -f'], capture_output=True, timeout=8)
                        except subprocess.TimeoutExpired: pass
            except (subprocess.TimeoutExpired, InterruptedError): pass
            remaining = deadline-time.monotonic()
            if remaining <= 0: break
            try:
                r = subprocess.run(STEAMOS+['cat /etc/hostname; cat /proc/sys/kernel/random/boot_id'], capture_output=True, text=True, timeout=min(8, remaining))
                lines = r.stdout.splitlines()
                if r.returncode == 0 and len(lines) == 2 and re.fullmatch('[0-9a-f-]{36}', lines[1]):
                    if lines[1] != before_id:
                        return {'returned': True, 'boot_id': lines[1], 'native_seen': native,
                                'native_source': native_source, 'source_matches': native_source == source, 'native_failures': sorted(failures), 'native_ssh_attempts': native_attempts,
                                'armed_return_reboot': armed_reboot}
                    last_old = True
                else: last_old = False
            except subprocess.TimeoutExpired: last_old = False
            probe += 1
            time.sleep(min(2, max(0, deadline-time.monotonic())))
        return {'returned': False, 'old_linux_responsive': last_old, 'native_seen': native,
                'native_source': native_source, 'source_matches': native_source == source, 'native_failures': sorted(failures), 'native_ssh_attempts': native_attempts,
                'armed_return_reboot': armed_reboot}


def boot_current(before):
    match = re.search(r'^BootCurrent: ([0-9A-Fa-f]{4})$', before.get('efibootmgr', ''), re.M)
    return match.group(1).upper() if match else None


def plug_cycle(off, on, wait_s, out):
    """Turns a machine's smart plug off and on again (macOS Shortcuts on the controller, stability/HARDWARE.md): the way
    back from a power-off. Each shortcut is bounded and tried twice."""
    steps = []
    for name in (off, on):
        for attempt in (1, 2):
            try:
                r = subprocess.run(['shortcuts', 'run', name], capture_output=True, text=True, timeout=30)
                steps.append({'shortcut': name, 'attempt': attempt, 'exit_code': r.returncode})
                if r.returncode == 0: break
            except subprocess.TimeoutExpired:
                steps.append({'shortcut': name, 'attempt': attempt, 'timeout': True})
        if name == off: time.sleep(wait_s)
    (out/'plug-cycle.json').write_text(json.dumps(steps, indent=2)+'\n')
    return {'steps': steps, 'ok': all(any(s.get('exit_code') == 0 for s in steps if s['shortcut'] == n) for n in (off, on))}


def choose_entry(raw):
    for value in range(0xD030, 0xD100):
        number = f'{value:04X}'
        if not re.search(r'^Boot'+number, raw, re.M): return number
    raise ValueError('no free owned EFI entry number')


def execute(manifest, image, out, backend, interrupted=lambda: False):
    started = time.monotonic()
    target = manifest.get('target', 'deck')
    profile = manifest.get('profile', target+'-boot')
    observational = profile == 'deck-observe-return'
    if observational and target != 'deck': raise ValueError('return-only profile is Deck-specific')
    # TARGET-power-off: the image powers the machine off at its end (ACPI S5); it must stay off until its plug is
    # cycled, then the usual return and restoration follow.
    power_off = profile.endswith('-power-off')
    observation_budget = manifest['duration_seconds'] if observational else manifest['duration_seconds']+(600 if profile=='indite-installed' else 360)
    if profile=='indite-installed' and getattr(backend,'qualify',None): observation_budget += 240
    evidence = {'native_entry': 'unproved', 'native_ssh': 'unproved', 'guest_source': 'unproved', 'apps': 'unproved', 'full_boot_acceptance': 'unproved'}
    new_return = False
    state = {'started_unix': time.time(), 'target': manifest.get('target', 'deck'), 'status': 'fail', 'phase': 'preflight', 'restoration_verified': False,
             'profile': profile, 'acceptance_scope': 'return-restoration-only' if observational else 'native-ssh-source-return-restoration',
             'evidence': evidence, 'return_restoration_verified': False,
             'safe_to_release': False, 'source_commit_claimed': manifest['source_commit_claimed'],
             'artifact_sha256': manifest['artifacts'][0]['sha256'], 'hardware_verified': False}
    config = {'target': manifest.get('target', 'deck'), 'token': secrets.token_hex(16), 'size': manifest['artifacts'][0]['size'],
              'sha256': manifest['artifacts'][0]['sha256']}
    if target in ('indite','enlight'):
        config['return_policy'] = ('current-kernel-one-shot' if target=='indite' or profile in ('enlight-boot-current', 'enlight-power-off')
                                   else 'normal-default')
    mutated = False; rebooted = False; before = None; problem = None; observation = None
    def update(**values): state.update(values); save(out/'result.json', state)
    update()
    try:
        before = backend.action('baseline', config)
        save(out/'baseline.json', before)
        config['before'] = before; config['entry'] = choose_entry(before['efibootmgr'])
        if interrupted(): raise InterruptedError('interrupted before staging')
        mutated = True; update(phase='stage', entry=config['entry'])
        selected = backend.action('stage', config, image)
        save(out/'selected.json', selected)
        update(preboot_preparation_seconds=round(time.monotonic()-started, 3))
        if interrupted(): raise InterruptedError('interrupted before reboot')
        rebooted = True; update(phase='reboot-requested')
        save(out/'reboot.json', backend.reboot())
        update(phase='waiting-for-return')
        # Only the Deck has an armed SD desktop the firmware may boot instead of SteamOS.
        armed_return = {'steamos_entry': boot_current(before)} if target == 'deck' else {}
        observation = backend.observe(before['boot_id'], manifest['source_commit_claimed'],
                                      observation_budget, interrupted, **armed_return)
        save(out/'observation.json', observation)
        if power_off:
            if observation['returned']:
                raise RuntimeError('the machine came back by itself: it reset instead of powering off')
            if not observation.get('native_seen'):
                raise RuntimeError('native SSH never answered: no proof the image ran to its power-off')
            update(phase='power-cycle', held_off_seconds=observation_budget)
            cycled = backend.power_cycle()
            save(out/'power-cycle.json', cycled)
            if not cycled['ok']: raise RuntimeError('the plug cycle did not complete')
            back = backend.observe(before['boot_id'], manifest['source_commit_claimed'], 600, interrupted, **armed_return)
            save(out/'observation-after-cycle.json', back)
            observation = {**observation, 'returned': back['returned'], 'boot_id': back.get('boot_id'),
                           'old_linux_responsive': back.get('old_linux_responsive'), 'power_off_held': True}
            evidence = {**evidence, 'power_off': 'held off until the plug cycle'}
        if observation.get('armed_return_reboot'): update(armed_return_reboot=observation['armed_return_reboot'])
        # The manifest's `required` lines (a check image's "all checks passed"), in anything native SSH captured.
        captured = ''.join(p.read_text(errors='replace') for p in sorted(out.glob('native-*.log')))
        missing = ['missing: '+m for m in (manifest.get('options') or {}).get('required', []) if m not in captured]
        if missing: observation['native_failures'] = [*observation.get('native_failures', []), *missing]
        evidence = {**evidence,
                    'native_entry': 'observed' if observation.get('native_seen') else 'unproved',
                    'native_ssh': 'observed' if observation.get('native_seen') else 'unproved',
                    'guest_source': ('matching-report' if observation.get('source_matches') else 'mismatching-report') if observation.get('native_source') else 'unproved'}
        update(evidence=evidence, native_failure_markers=observation.get('native_failures', []),
               native_source_report=observation.get('native_source'), observed_return_boot_id=observation.get('boot_id'))
        if not observation['returned']:
            raise TimeoutError('no new SteamOS boot observed within deadline')
        if not observation.get('boot_id') or observation['boot_id'] == before['boot_id']:
            raise RuntimeError('SteamOS return did not prove a new boot ID')
        new_return = True
        if not observational and (not observation['native_seen'] or not observation['source_matches']):
            raise RuntimeError('native SSH or matching source marker missing')
        if not observational and observation.get('native_failures'):
            raise RuntimeError('native failure marker observed')
        if interrupted(): raise InterruptedError('interrupted during boot')
    except BaseException as error:
        problem = error
        update(error=repr(error))
    finally:
        if mutated:
            try:
                # A remote stage timeout may still be executing; do not race it.
                if isinstance(problem, (subprocess.TimeoutExpired, RemoteUncertain)) and not rebooted:
                    raise RuntimeError('staging command timed out; lease retained for inspection')
                if rebooted and observation is None:
                    observation = backend.observe(before['boot_id'], manifest['source_commit_claimed'], manifest['duration_seconds'] if observational else 360, interrupted,
                                                  **({'steamos_entry': boot_current(before)} if target == 'deck' else {}))
                    save(out/'observation.json', observation)
                if rebooted and not observation['returned'] and not observation.get('old_linux_responsive'):
                    raise RuntimeError('SteamOS unreachable; lease retained for recovery')
                update(phase='restore')
                receipt = backend.action('restore', config)
                save(out/'restore.json', receipt)
                if receipt.get('run_trace_base64'): (out/'run-trace.txt').write_bytes(base64.b64decode(receipt['run_trace_base64']))
                if not receipt.get('restored'): raise RuntimeError('restoration was not verified')
                update(restoration_verified=True, safe_to_release=True, return_restoration_verified=new_return)
            except BaseException as error:
                update(recovery_error=repr(error), safe_to_release=False)
        elif before is not None:
            update(safe_to_release=True, restoration_verified=True)
        # Baseline failure may have left an uncertain mount; keep the lease.
        update(phase='finished', finished_unix=time.time(), status='pass' if problem is None and state['restoration_verified'] else 'fail')
    return state


def main():
    manifest = json.loads(Path(sys.argv[1]).read_text()); out = Path(sys.argv[2]); image = manifest['artifacts'][0]['path']
    stopped = [False]
    def stop(signum, frame): stopped[0] = True
    signal.signal(signal.SIGINT, stop); signal.signal(signal.SIGTERM, stop)
    ticket = os.environ.get('GPUQ_TICKET')
    if not ticket or not ticket.isdigit(): raise RuntimeError('must run inside a gpuq lease')
    last = [0.0]
    def interrupted():
        if stopped[0] or (out/'STOP').exists(): return True
        if time.monotonic() - last[0] < 15: return False
        last[0] = time.monotonic()
        try:
            r = subprocess.run(['gpuq', '--on', 'deck', '--json', 'status', ticket],
                               capture_output=True, text=True, timeout=12, check=True)
            own = json.loads(r.stdout).get('you') or {}
            if own.get('id') != int(ticket) or own.get('state') != 'running' or own.get('yield_requested'):
                stopped[0] = True
        except (OSError, ValueError, subprocess.SubprocessError):
            stopped[0] = True
        return stopped[0]
    result = None
    try: result = execute(manifest, image, out, Backend(out, native_probe=manifest.get('profile') != 'deck-observe-return'), interrupted)
    finally:
        if result is None or not result['safe_to_release']: hold_unsafe(out, ticket)
    return 0 if result['status'] == 'pass' else 1


if __name__ == '__main__': sys.exit(main())
