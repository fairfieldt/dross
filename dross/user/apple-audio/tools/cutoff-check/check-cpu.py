#!/usr/bin/env python3
"""Build and boot the integrated cutoff wrappers on4 QEMU ARM64 CPUs, RAM only."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[5]

def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--projection-manifest', type=Path, required=True)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    a = parser.parse_args()
    work, evidence = a.work.resolve(), a.evidence.resolve()
    if work.exists() or not work.is_relative_to(ROOT / 'target'):
        parser.error('--work must be NEW under this source projection target/')
    if evidence.exists() or 'results' not in evidence.parts or 'target' in evidence.parts:
        parser.error('--evidence must be NEW persistent results/')
    receipt = json.loads(a.projection_manifest.read_text())
    if Path(receipt['projection']).resolve() != ROOT:
        parser.error('projection receipt does not name this source root')
    for rel, wanted in receipt['source_hashes'].items():
        if sha(ROOT / rel) != wanted:
            parser.error('source changed: ' + rel)
    work.mkdir(parents=True)
    evidence.mkdir(parents=True)
    commands = []
    started = time.monotonic()
    passed = False
    checks = {}
    env = dict(os.environ)

    def run(name, cmd, *, timeout=60, build_env=None, cwd=None):
        record = {'name': name, 'argv': list(map(str, cmd)), 'cwd': str(cwd or ROOT / 'dross')}
        if build_env:
            record['env'] = {key: build_env[key] for key in ('RUSTFLAGS', 'DROSS_A64_INIT') if key in build_env}
        begin = time.monotonic()
        with (evidence / (name + '.log')).open('w') as log:
            result = subprocess.run(record['argv'], cwd=record['cwd'], env=build_env or env,
                                    stdout=log, stderr=subprocess.STDOUT, timeout=timeout)
        record.update(status=result.returncode, elapsed_seconds=time.monotonic()-begin)
        commands.append(record)
        if result.returncode:
            raise RuntimeError(name + ' failed; see persistent log')

    try:
        native_env = dict(env, RUSTFLAGS='-C link-arg=-zmax-page-size=4096')
        run('build-init', ['cargo', 'build', '--offline', '--release', '-p', 'init', '--target', 'aarch64-unknown-none', '--target-dir', work / 'cargo'], build_env=native_env)
        run('build-client', ['cargo', 'build', '--offline', '--release', '--manifest-path', Path(__file__).parent / 'native/Cargo.toml', '--target', 'aarch64-unknown-none', '--target-dir', work / 'cargo'], build_env=native_env)
        init = work / 'init'
        client = work / 'audio-cutoff-cpucheck'
        run('compact-init', [sys.executable, ROOT / 'dross/rv64/module.py', work / 'cargo/aarch64-unknown-none/release/init', init])
        run('compact-client', [sys.executable, ROOT / 'dross/rv64/module.py', work / 'cargo/aarch64-unknown-none/release/audio-cutoff-cpucheck', client])
        kernel_env = dict(env, DROSS_A64_INIT=str(init), RUSTFLAGS='-C link-arg=-zmax-page-size=4096')
        # Compile the actual no-fixture branch too. It has no native high grant.
        run('check-native-kernel', ['cargo', 'check', '--offline', '--release', '-p', 'dross', '--target', 'aarch64-unknown-none-softfloat', '--target-dir', work / 'cargo'], build_env=kernel_env)
        run('build-fixture-kernel', ['cargo', 'build', '--offline', '--release', '-p', 'dross', '--features', 'audio-cutoff-fixture', '--target', 'aarch64-unknown-none-softfloat', '--target-dir', work / 'cargo'], build_env=kernel_env)
        image = work / 'kernel.Image'
        run('kernel-image', [sys.executable, ROOT / 'dross/aarch64/image.py', work / 'cargo/aarch64-unknown-none-softfloat/release/dross', image])
        conf = work / 'init.conf'
        conf.write_text('native-check audio-cutoff-cpucheck 0 @hardware/audio-cutoff-fixture=descriptor @module/audio-cutoff-cpucheck=image %cpu=0\nreboot\n')
        bundle = work / 'modules.bundle'
        run('pack', [sys.executable, ROOT / 'dross/rv64/pack.py', bundle,
                     'init=' + str(init), 'audio-cutoff-cpucheck=' + str(client), 'init.conf=' + str(conf)])
        run('serial', ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host', '-smp', '4', '-m', '512M', '-kernel', image, '-initrd', bundle, '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none'], timeout=45)
        text = (evidence / 'serial.log').read_text()
        checks = {
            'actual_wrappers': 'actual capability/close/death wrappers 12 cases PASS; RAM only' in text,
            'actual_remote_close_during_high': 'remote actual HANDLE_CLOSE during RAM high repaired low and discarded receipt PASS' in text,
            'actual_transfer_and_thread_exit': 'preclaim transfer, peer-close rollback, bound transfer refusal and final thread cutoff PASS' in text,
            'actual_syscall_and_timer': 'actual SVC117 + resource/close/death admission + remote high-close race + CPU0 generic-timer expiry PASS; RAM only' in text,
            'low_receipts': all(('AUDIO CUTOFF LOW: ' + tag) in text for tag in ('idle', 'vm16MiB', 'handles512')),
            'normal_exit': 'audio-cutoff-cpucheck exited with Ok(0)' in text,
            'clean_shutdown': 'aarch64: shutdown (success)' in text,
            'no_panic': not any(x in text for x in ('panicked at', 'panic on cpu', 'shutdown (failure)')),
        }
        passed = all(checks.values())
        if not passed:
            raise RuntimeError('CPU fixture acceptance failed; see serial.log')
    finally:
        after = {rel: sha(ROOT / rel) for rel in receipt['source_hashes']}
        changed = [rel for rel, before in receipt['source_hashes'].items() if after[rel] != before]
        artifacts = {str(p.relative_to(work)): {'sha256': sha(p), 'bytes': p.stat().st_size}
                     for p in work.glob('*') if p.is_file()}
        result = {
            'passed': passed and not changed,
            'scope': 'Actual integrated4CPU QEMU kernel + SVC117/resource/close/process-death/Gate/timer wrappers over typed ordinary RAM only. No physical GPIO/PMGR, native IRQ bound, codec mute, DMA stop or250ms protection proof.',
            'projection_manifest_sha256': sha(a.projection_manifest),
            'source_changes': changed, 'commands': commands, 'checks': checks,
            'artifacts': artifacts, 'elapsed_seconds': time.monotonic()-started,
            'cleanup': 'Root owns this active build/run cohort; delete work and projection after the final consumer, keep all evidence logs.',
        }
        (evidence / 'acceptance.json').write_text(json.dumps(result, indent=2)+'\n')
    assert passed
    print('PASS integrated ARM64 kernel wrappers and timer expiry; RAM only')

if __name__ == '__main__':
    main()
