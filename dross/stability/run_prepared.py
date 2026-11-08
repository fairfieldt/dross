#!/usr/bin/env python3
"""Run a prepared finite profile and retain its evidence.

Only the phone VM adapter is implemented. No hardware access is performed.
"""
import argparse
from datetime import datetime, timezone
import json
import os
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


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--manifest', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    try:
        result = run_phone(args.manifest, args.out)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2))
    return 0 if result['status'] == 'pass' else 1


if __name__ == '__main__': sys.exit(main())
