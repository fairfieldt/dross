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
import signal
import subprocess
import sys
import time
import run_manifest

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
    manifest, files = inputs(manifest_path)
    out = out.resolve()
    if 'target' in out.parts:
        raise ValueError('results must be outside target')
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    result = {'target': 'phone-vm', 'profile': 'phone-boot', 'started': now(),
              'status': 'error', 'source_commit_claimed': manifest['source_commit_claimed'],
              'source_provenance': 'build manifest agrees; build origin not independently verified',
              'guest_shutdown_verified': False}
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



def run_deck(manifest_path, out):
    manifest = run_manifest.verify(json.loads(manifest_path.read_text()))
    if manifest['target'] != 'deck' or manifest['profile'] != 'deck-boot' or len(manifest['artifacts']) != 1:
        raise ValueError('Deck requires profile deck-boot and exactly one EFI artifact')
    out = out.resolve()
    if 'target' in out.parts: raise ValueError('results must be outside target')
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    (out/'inputs.json').write_text(json.dumps(manifest, indent=2)+'\n')
    sources = [ROOT/'stability'/name for name in ('run_prepared.py', 'run_manifest.py', 'deck_run.py', 'deck_remote.py', 'deck_inventory.py')]
    context = {'hostname': platform.node(), 'platform': platform.platform(), 'cwd': os.getcwd(),
               'controller_source_sha256': {p.name: run_manifest.digest(p) for p in sources}}
    (out/'controller.json').write_text(json.dumps(context, indent=2)+'\n')
    ticket = None
    try:
        minutes = math.ceil((manifest['duration_seconds']+900)/60)
        request = subprocess.run(['gpuq', '--on', 'deck', '--json', 'request', 'finite Deck boot',
                                  '--est', str(minutes), '--owner', 'dross prepared run'],
                                 capture_output=True, text=True, check=True, timeout=30)
        reply = json.loads(request.stdout)
        ticket = int(reply['ticket']['id'])
        (out/'ticket.json').write_text(json.dumps(reply, indent=2)+'\n')
        wait = subprocess.run(['gpuq', '--on', 'deck', 'wait', str(ticket), '--timeout', '3600'],
                              capture_output=True, text=True, timeout=3620)
        (out/'wait.log').write_text(wait.stdout+wait.stderr)
        if wait.returncode != 0:
            raise RuntimeError(f'lease wait did not grant ticket {ticket}; inspect ticket before retrying')
        command = ['gpuq', '--on', 'deck', 'run', str(ticket), '--', 'lockf', '-t', '3600', '/tmp/deck.lock',
                   sys.executable, str(ROOT/'stability/deck_run.py'), str(out/'inputs.json'), str(out)]
        (out/'command.json').write_text(json.dumps(command, indent=2)+'\n')
        old_handlers = {}
        def stop(signum, frame): (out/'STOP').touch()
        for signum in (signal.SIGINT, signal.SIGTERM):
            old_handlers[signum] = signal.signal(signum, stop)
        try:
            with (out/'controller.log').open('wb') as log:
                process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
                process.wait()
        finally:
            for signum, handler in old_handlers.items(): signal.signal(signum, handler)
        result_path = out/'result.json'
        if not result_path.exists(): raise RuntimeError(f'controller ended without a result; retain ticket {ticket}')
        result = json.loads(result_path.read_text())
        if not result.get('safe_to_release'):
            raise RuntimeError(f'restoration not verified; retain ticket {ticket}')
        status = subprocess.run(['gpuq', '--on', 'deck', '--json', 'status', str(ticket)],
                                capture_output=True, text=True, check=True, timeout=30)
        lease = json.loads(status.stdout)
        (out/'lease-final.json').write_text(json.dumps(lease, indent=2)+'\n')
        own = lease.get('you') or {}
        if own.get('id') != ticket or own.get('state') != 'running':
            raise RuntimeError(f'cannot verify current ticket {ticket}; do not release')
        if own.get('yield_requested'):
            command = ['gpuq', '--on', 'deck', 'yield', str(ticket)]
        else:
            command = ['gpuq', '--on', 'deck', 'release', str(ticket), '-r',
                       'Deck finite run '+result['status']+'; restoration verified']
        subprocess.run(command, check=True, timeout=30)
        result['lease_action'] = 'yielded' if own.get('yield_requested') else 'released'
        (out/'result.json').write_text(json.dumps(result, indent=2)+'\n')
        return result
    except BaseException as error:
        (out/'supervisor-error.json').write_text(json.dumps({'error': repr(error), 'ticket': ticket,
            'lease_action': 'not released; inspect ticket and device'}, indent=2)+'\n')
        raise


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--manifest', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    try:
        prepared = json.loads(args.manifest.read_text())
        result = run_deck(args.manifest, args.out) if prepared.get('target') == 'deck' else run_phone(args.manifest, args.out)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2))
    return 0 if result['status'] == 'pass' else 1


if __name__ == '__main__': sys.exit(main())
