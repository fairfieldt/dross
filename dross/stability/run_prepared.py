#!/usr/bin/env python3
"""Run a prepared finite profile and retain its evidence.

Deck hardware and phone VM adapters use a retained input manifest.
"""
import argparse
from datetime import datetime, timezone
import json
import math
import os
import platform
from pathlib import Path
import shutil
import shlex
import signal
import subprocess
import sys
import time
import run_manifest
import controller_identity

ROOT = Path(__file__).resolve().parents[1]
FILES = ('kernel.Image', 'desktop.bundle', 'data.img', 'manifest.json')


def now():
    return datetime.now(timezone.utc).isoformat()


def inputs(path):
    manifest = run_manifest.verify(json.loads(path.read_text()))
    if manifest['target'] != 'phone-vm' or manifest['profile'] != 'phone-boot':
        raise ValueError('only target phone-vm and profile phone-boot are implemented')
    files = {Path(x['path']).name: Path(x['path']) for x in manifest['artifacts']}
    if len(files) != len(manifest['artifacts']) or set(files) != set(FILES):
        raise ValueError('phone VM requires kernel.Image, desktop.bundle, data.img and manifest.json')
    build = json.loads(files['manifest.json'].read_text())
    if build.get('profile') != '6t' or build.get('source_sha') != manifest['source_commit_claimed']:
        raise ValueError('build manifest profile or declared source does not match')
    for name in ('kernel.Image', 'desktop.bundle'):
        entry = build['files'][name]
        if run_manifest.digest(files[name]) != entry['sha256'] or files[name].stat().st_size != entry['bytes']:
            raise ValueError('build manifest mismatch: '+name)
    return manifest, files


def stop_group(process):
    if process.poll() is not None:
        return
    try: os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError: return
    try: process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try: os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError: pass
        process.wait(timeout=5)


def run_phone(manifest_path, out):
    preparation_started = time.monotonic()
    manifest, files = inputs(manifest_path)
    out = out.resolve()
    if 'target' in out.parts:
        raise ValueError('results must be outside target')
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    result = {'target': 'phone-vm', 'profile': 'phone-boot', 'started': now(),
              'status': 'error', 'source_commit_claimed': manifest['source_commit_claimed'],
              'source_provenance': 'build manifest agrees; build origin not independently verified',
              'guest_shutdown_verified': False,
              'controller_source_sha256': {p.name: run_manifest.digest(p) for p in
                  [ROOT/'stability/run_prepared.py', ROOT/'aarch64/run-desktop.py', ROOT/'aarch64/desktop_profile.py']}}
    process = None
    try:
        (out/'inputs.json').write_text(json.dumps(manifest, indent=2)+'\n')
        staged = out/'vm'
        staged.mkdir(mode=0o700)
        for name, path in files.items():
            shutil.copyfile(path, staged/name)
        # Detect source changes during the copy, including the mutable disk.
        for entry in manifest['artifacts']:
            copy = staged/Path(entry['path']).name
            if copy.stat().st_size != entry['size'] or run_manifest.digest(copy) != entry['sha256']:
                raise ValueError('copied artifact differs from verified input: '+copy.name)
        result['preparation_seconds'] = round(time.monotonic()-preparation_started, 3)
        command = [sys.executable, str(ROOT/'aarch64/run-desktop.py'), str(staged), '--headless']
        result['command'] = command
        started = time.monotonic()
        with (out/'controller.log').open('wb') as log:
            process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            try:
                code = process.wait(timeout=manifest['duration_seconds'])
                result['vm_exit_code'] = code
                result['stop_reason'] = 'vm-exit'
            except subprocess.TimeoutExpired:
                result['stop_reason'] = 'profile-deadline'
                stop_group(process)
        result['run_seconds'] = round(time.monotonic()-started, 3)
        logs = list(staged.glob('run-*/serial.log'))
        if len(logs) != 1:
            raise RuntimeError('expected exactly one VM serial log')
        text = logs[0].read_text(errors='replace')
        marker = 'DROSS_SOURCE_SHA='+manifest['source_commit_claimed']
        result['source_marker_seen'] = marker in text
        # QEMU exit alone does not prove an orderly guest shutdown.
        result['failure_markers'] = [m for m in ('panic on cpu', 'kernel fault', 'checks FAILED', 'BadElf') if m in text]
        result['status'] = 'pass' if result['source_marker_seen'] and not result['failure_markers'] and (result['stop_reason'] == 'profile-deadline' or result['vm_exit_code'] == 0) else 'fail'
    except BaseException as error:
        result['error'] = repr(error)
        raise
    finally:
        if process is not None: stop_group(process)
        result['finished'] = now()
        (out/'result.json').write_text(json.dumps(result, indent=2)+'\n')
    return result



def run_hardware(manifest_path, out, target):
    preparation_started = time.monotonic()
    identity = controller_identity.inspect(target)
    manifest = run_manifest.verify(json.loads(manifest_path.read_text()))
    expected_count = 2 if target == 'five' else 1
    profiles = {target+'-boot'}
    if target == 'five': profiles.add('five-desktop')
    if target == 'deck': profiles.add('deck-observe-return')
    if target == 'enlight': profiles.add('enlight-boot-current')
    if target == 'indite': profiles.add('indite-installed')
    if target in ('indite', 'enlight', 'deck'): profiles.add(target+'-power-off')
    # Five also boots a standalone acceptance image, which carries its programs: the kernel alone.
    counts = {expected_count, 1} if target == 'five' and manifest['profile'] == 'five-boot' else {expected_count}
    if manifest['target'] != target or manifest['profile'] not in profiles or len(manifest['artifacts']) not in counts:
        raise ValueError(f'{target} requires a supported profile and {expected_count} artifact(s)')
    if manifest['profile'] == 'five-desktop':
        import five_desktop
        five_desktop.validate(manifest)
    if manifest['profile'] == 'indite-installed':
        import mac_installed
        mac_installed.receipt_for(manifest)
    out = out.resolve()
    if 'target' in out.parts: raise ValueError('results must be outside target')
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    (out/'inputs.json').write_text(json.dumps(manifest, indent=2)+'\n')
    if target == 'deck': names = ('run_prepared.py', 'run_manifest.py', 'deck_run.py', 'deck_remote.py', 'deck_inventory.py')
    elif target == 'five': names = ('run_prepared.py', 'run_manifest.py', 'five_run.py', 'five_guard.py', 'five_desktop.py', 'ownership.py', 'controller_identity.py')
    else: names = ('run_prepared.py', 'run_manifest.py', 'deck_run.py', 'mac_run.py', 'mac_remote.py', 'mac_grub.py')
    names = tuple(dict.fromkeys((*names, 'ownership.py', 'controller_identity.py')))
    if manifest['profile']=='indite-installed': names += ('mac_installed.py','indite_install.py','indite_install_remote.py')
    sources = [ROOT/'stability'/name for name in names]
    if target == 'five': sources += [ROOT/'rv64'/name for name in ('run-unmatched.py', 'netboot.py', 'private_dtb.py', 'fdt_entropy.py', 'boot_time.py', 'unmatched.cfg')]
    context = {'identity': identity, 'hostname': platform.node(), 'platform': platform.platform(), 'cwd': os.getcwd(),
               'controller_source_sha256': {p.name: run_manifest.digest(p) for p in sources}}
    (out/'controller.json').write_text(json.dumps(context, indent=2)+'\n')
    ticket = None
    try:
        if target == 'five': stage_five(manifest, out)
        context['preparation_seconds'] = round(time.monotonic()-preparation_started, 3)
        (out/'controller.json').write_text(json.dumps(context, indent=2)+'\n')
        desktop_stop = out.parent/'STOP' if manifest['profile'] in ('five-desktop','indite-installed') else None
        if desktop_stop and desktop_stop.exists(): raise RuntimeError('desktop stopped before lease request')
        minutes = math.ceil((manifest['duration_seconds']+900)/60)
        label = 'Indite installed desktop' if manifest['profile']=='indite-installed' else 'Five normal desktop' if manifest['profile'] == 'five-desktop' else 'Deck return/restoration observation' if manifest['profile'] == 'deck-observe-return' else 'finite '+target+' boot'
        request = subprocess.run(['gpuq', '--on', target, '--json', 'request', label,
                                  '--est', str(minutes), '--owner', 'dross prepared run'],
                                 capture_output=True, text=True, check=True, timeout=30)
        reply = json.loads(request.stdout)
        ticket = int(reply['ticket']['id'])
        (out/'ticket.json').write_text(json.dumps(reply, indent=2)+'\n')
        if desktop_stop: await_lease(target, ticket, out, desktop_stop)
        else: await_lease(target, ticket, out)
        current_identity = controller_identity.inspect(target)
        if current_identity != identity: raise RuntimeError('registered controller changed while waiting')
        if target == 'deck':
            locked = ['lockf', '-t', '3600', '/tmp/deck.lock', sys.executable, str(ROOT/'stability/deck_run.py')]
        elif target == 'five':
            locked = [sys.executable, str(ROOT/'stability/five_guard.py')]
        else:
            locked = [sys.executable, str(ROOT/'stability/mac_run.py')]
        command = ['gpuq', '--on', target, 'run', str(ticket), '--', *locked, str(out/'inputs.json'), str(out)]
        if target in ('indite','enlight'): command.append(str(ticket))
        (out/'command.json').write_text(json.dumps(command, indent=2)+'\n')
        old_handlers = {}
        def stop(signum, frame): (out/'STOP').touch()
        for signum in (signal.SIGINT, signal.SIGTERM):
            old_handlers[signum] = signal.signal(signum, stop)
        try:
            with (out/'controller.log').open('wb') as log:
                env = os.environ.copy()
                if target == 'five': env['UNMATCHED_BOARD_LOG'] = str(out/'board-usage.jsonl')
                process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True, env=env)
                process.wait()
        finally:
            for signum, handler in old_handlers.items(): signal.signal(signum, handler)
        result_path = out/'result.json'
        if not result_path.exists(): raise RuntimeError(f'controller ended without a result; retain ticket {ticket}')
        result = json.loads(result_path.read_text())
        if not result.get('safe_to_release'):
            raise RuntimeError(f'restoration not verified; retain ticket {ticket}')
        status = subprocess.run(['gpuq', '--on', target, '--json', 'status', str(ticket)],
                                capture_output=True, text=True, check=True, timeout=30)
        lease = json.loads(status.stdout)
        (out/'lease-final.json').write_text(json.dumps(lease, indent=2)+'\n')
        own = lease.get('you') or {}
        if own.get('id') != ticket or own.get('state') != 'running':
            raise RuntimeError(f'cannot verify current ticket {ticket}; do not release')
        if own.get('yield_requested'):
            command = ['gpuq', '--on', target, 'yield', str(ticket)]
        else:
            command = ['gpuq', '--on', target, 'release', str(ticket), '-r',
                       target+' '+manifest['profile']+' '+result['status']+'; restoration verified']
        subprocess.run(command, check=True, timeout=30)
        result['lease_action'] = 'yielded' if own.get('yield_requested') else 'released'
        (out/'result.json').write_text(json.dumps(result, indent=2)+'\n')
        return result
    except BaseException as error:
        (out/'supervisor-error.json').write_text(json.dumps({'error': repr(error), 'ticket': ticket,
            'lease_action': 'not released; inspect ticket and device'}, indent=2)+'\n')
        raise


def await_lease(target, ticket, out, stop_path=None):
    """Waits for as long as the ticket is queued: nothing is held before the grant. If the wait ends any other way,
    including a signal, cancels the ticket, so the queue doesn't grant the machine to a runner that has gone."""
    granted = False
    def interrupt(signum, frame): raise KeyboardInterrupt
    old_handler = signal.signal(signal.SIGTERM, interrupt)
    try:
        with (out/'wait.log').open('a') as log:
            while True:
                if stop_path and stop_path.exists(): raise RuntimeError('desktop stopped while queued')
                # gpuq wait: 0 granted, 2 timed out (still queued), 3 ended.
                seconds = 30 if stop_path else 3600
                wait = subprocess.run(['gpuq', '--on', target, 'wait', str(ticket), '--timeout', str(seconds)],
                                      capture_output=True, text=True, timeout=seconds+20)
                log.write(wait.stdout+wait.stderr); log.flush()
                if wait.returncode == 0: granted = True; return
                if wait.returncode != 2:
                    raise RuntimeError(f'lease wait for ticket {ticket} ended with gpuq exit {wait.returncode}')
    finally:
        signal.signal(signal.SIGTERM, old_handler)
        if not granted:
            subprocess.run(['gpuq', '--on', target, 'cancel', str(ticket), '-r', 'prepared run stopped before its lease'],
                           capture_output=True, text=True, timeout=30)


def stage_five(manifest, out):
    """Retain and validate both RAM-boot inputs before requesting a board."""
    staged = out/'artifacts'; staged.mkdir(mode=0o700)
    for entry, name in zip(manifest['artifacts'], ('kernel.Image', 'desktop.bundle')):
        source = entry['path']; dest = staged/name
        if run_manifest.remote(source):
            with dest.open('xb') as stream:
                subprocess.run(run_manifest.fetch_command(source), stdout=stream, check=True, timeout=600)
        else: shutil.copyfile(source, dest)
        if dest.stat().st_size != entry['size'] or run_manifest.digest(dest) != entry['sha256']:
            raise ValueError('staged Five input mismatch: '+name)
    import five_run
    runner = five_run.load_runner()
    image = runner.read_payload(staged/'kernel.Image', 32*1024*1024, 'Image')
    if not (staged/'desktop.bundle').exists():
        runner.validate_layout(image, None)
        runner.netboot.check_public(image, 'Image')
        return
    bundle = runner.read_payload(staged/'desktop.bundle', runner.MAX_INITRD, 'initrd')
    runner.validate_bundle(bundle); runner.validate_layout(image, len(bundle))
    runner.netboot.check_public(image, 'Image'); runner.netboot.check_public(bundle, 'initrd')
    if manifest['profile'] == 'five-desktop':
        import five_desktop
        five_desktop.save(out/'modules.json', five_desktop.normal_bundle(bundle))


def run_deck(manifest_path, out):
    return run_hardware(manifest_path, out, 'deck')


def run_five(manifest_path, out):
    return run_hardware(manifest_path, out, 'five')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--manifest', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    try:
        prepared = json.loads(args.manifest.read_text())
        target = prepared.get('target')
        if target == 'deck': result = run_deck(args.manifest, args.out)
        elif target == 'five': result = run_five(args.manifest, args.out)
        elif target in ('indite', 'enlight'): result = run_hardware(args.manifest, args.out, target)
        elif target == 'cohort-vm':
            import cohort_vm
            result = cohort_vm.run(args.manifest, args.out)
        else: result = run_phone(args.manifest, args.out)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2))
    return 0 if result['status'] == 'pass' else 1


if __name__ == '__main__': sys.exit(main())
