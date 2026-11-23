#!/usr/bin/env python3
"""Private full-kernel cold progress SVC/observer CPU qualification on QEMU virt."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import selectors
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parent
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

REQUIRED = [
    b'DROSS_COLD_PROGRESS_CPU_FIXTURE_V1: QEMU RAM only',
    b'COLD FULL SVC: BEGIN engine held, observer query/publish returned PASS',
    b'COLD FULL SVC: CHECK view/engine held, observer query/publish returned PASS',
    b'COLD FULL SVC: TOPOLOGY view/engine held, phase4, original epoch/deadline, bounded reread PASS',
    b'COLD FULL SVC: TOPOLOGY clock floor refusal before callback, no retry PASS',
    b'COLD FULL SVC: PASSIVE1 view/engine held, phase5, original epoch/deadline, coherent observer PASS',
    b'COLD FULL SVC: PASSIVE1 one attempt, sealed retry, cached evidence retained PASS',
    b'COLD FULL SVC: PASSIVE1 all three initially live D11s reach reset without release PASS',
    b'COLD FULL SVC: PASSIVE1 operation/clock failures retain uncertain stores and stop, no retry PASS',
    b'COLD FULL SVC: exact CR4 assert/release despite final entry; all three D11 reset/live branches PASS',
    b'COLD FULL SVC: partial operation/clock failures retain typed attempts, no later actions or rollback PASS',
    b'COLD FULL SVC: TOPOLOGY callbacks=4 PASSIVE1 callbacks=4 no callback replay PASS',
    b'COLD FULL SVC: exact slot/resource/READ/epoch denied, unchanged revision PASS',
    b'COLD FULL SVC: foreign process denied PASS',
    b'COLD FULL SVC: exact close and final thread exit sealed cold custody PASS',
    b'COLD FULL SVC: held handle table returned Busy PASS',
    b'COLD FULL SVC: held kernel ring returned Busy PASS',
    b'COLD FULL SVC: native kmsg pair readback=',
    b'COLD FULL SVC: TLS-in=',
    b'COLD FULL SVC: actual observer finished; coherent cached snapshots, TLS preserved PASS',
    b'apple-pcie-progress-cpu: PASS',
    b'aarch64: shutdown (success)',
]

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--cpus', default='1,4')
    p.add_argument('--timeout', type=float, default=30)
    p.add_argument('--accel', default='hvf' if platform.system() == 'Darwin' else 'kvm')
    a = p.parse_args()
    out, evidence = a.out.resolve(), a.evidence.resolve()
    out.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    cpus = [int(n) for n in a.cpus.split(',')]
    assert cpus and all(n in (1, 4) for n in cpus)
    # Source evidence precedes execution; retain failed and superseded run logs.
    files = subprocess.check_output(['git', 'ls-files', '-co', '--exclude-standard',
        'dross/kernel', 'dross/abi', 'dross/user/rt', 'dross/user/pcid', 'dross/user/init',
        'dross/.cargo/config.toml', 'dross/Cargo.toml', 'dross/Cargo.lock',
        'dross/aarch64/test-cold-progress.py'], cwd=REPO, text=True).splitlines()
    sources = {name: hashlib.sha256((REPO / name).read_bytes()).hexdigest()
               for name in sorted(set(files)) if (REPO / name).is_file()}
    manifest = {
        'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
        'tracked_diff_sha256': hashlib.sha256(subprocess.check_output(['git','diff','HEAD','--binary'],cwd=REPO)).hexdigest(),
        'sources': sources,
        'source_inventory_sha256': hashlib.sha256(json.dumps(sources, sort_keys=True).encode()).hexdigest(),
        'kernel_features': ['cold-progress-fixture'],
        'user_features': ['pcid/cold-progress-cpu-fixture'],
        'compiler': subprocess.check_output(['rustc', '--version'], text=True).strip(),
        'commands': [], 'runs': [],
    }
    manifest_path = evidence / 'manifest.json'
    def save():
        manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + '\n')
    def run(name, cmd, env=None):
        manifest['commands'].append({'cwd': str(ROOT), 'argv': cmd, 'env': env or {}})
        save()
        with (evidence / name).open('wb') as log:
            subprocess.run(cmd, cwd=ROOT, env={**os.environ, **(env or {})},
                           stdout=log, stderr=subprocess.STDOUT, check=True)
    save()
    cargo = out / 'cargo'
    env = {'CARGO_TARGET_DIR': str(cargo)}
    run('build-user.log', ['cargo', 'build', '--release', '--target', 'aarch64-unknown-none',
        '--config', 'profile.release.debug=0', '-p', 'init', '-p', 'pcid', '--features',
        'pcid/cold-progress-cpu-fixture', '--bin', 'init', '--bin', 'apple-pcie-progress-cpu'], env)
    native = cargo / 'aarch64-unknown-none/release'
    run('build-kernel.log', ['cargo', 'build', '--release', '--target', 'aarch64-unknown-none-softfloat',
        '--config', 'profile.release.debug=0', '-p', 'dross', '--features', 'cold-progress-fixture'],
        {**env, 'DROSS_A64_INIT': str(native / 'init')})
    image = out / 'cold-progress.Image'
    run('image.log', [sys.executable, 'aarch64/image.py',
        str(cargo / 'aarch64-unknown-none-softfloat/release/dross'), str(image)])
    conf = out / 'init.conf'
    conf.write_text('native-check apple-pcie-progress-cpu 0 @!hardware/cold-progress-cpu=fixture '
                    '@module/apple-pcie-progress-cpu=image\nreboot\n')
    bundle = out / 'cold-progress.modules'
    pack(bundle, [('init', native / 'init'), ('apple-pcie-progress-cpu', native / 'apple-pcie-progress-cpu'),
                  ('init.conf', conf)])
    manifest['image_sha256'] = hashlib.sha256(image.read_bytes()).hexdigest()
    manifest['bundle_sha256'] = hashlib.sha256(bundle.read_bytes()).hexdigest()
    for count in cpus:
        command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', a.accel,
            '-cpu', 'max' if a.accel == 'tcg' else 'host', '-smp', str(count), '-m', '512M',
            '-kernel', str(image), '-initrd', str(bundle), '-nographic', '-monitor', 'none',
            '-no-reboot', '-nic', 'none']
        manifest['commands'].append({'cwd': str(ROOT), 'argv': command, 'env': {}})
        save()
        output = bytearray()
        with (evidence / f'qemu-{count}cpu.log').open('wb') as log, subprocess.Popen(command,
                cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
            selector = selectors.DefaultSelector()
            selector.register(child.stdout, selectors.EVENT_READ)
            until = time.monotonic() + a.timeout
            try:
                while child.poll() is None:
                    if time.monotonic() >= until:
                        raise RuntimeError(f'{count} CPU QEMU timeout; see {log.name}')
                    if selector.select(.1):
                        chunk = os.read(child.stdout.fileno(), 65536)
                        output.extend(chunk); log.write(chunk); log.flush()
                remainder = child.stdout.read()
                output.extend(remainder); log.write(remainder)
            finally:
                if child.poll() is None:
                    child.kill(); child.wait()
                selector.close()
        missing = [m.decode() for m in REQUIRED if m not in output]
        failures = [m.decode() for m in [b'panic on cpu', b'panicked at', b'checks FAILED',
                    b'aarch64: shutdown (failure)', b'apple-pcie-progress-cpu: FAIL'] if m in output]
        manifest['runs'].append({'cpus': count, 'exit_code': child.returncode,
                                 'missing': missing, 'failures': failures})
        save()
        if child.returncode or missing or failures:
            raise RuntimeError(f'{count} CPU fixture failed: status={child.returncode}, '
                               f'missing={missing}, failures={failures}')
        print(f'PASS: full kernel/SVC/observer, {a.accel}, {count} CPUs; {evidence}', flush=True)

if __name__ == '__main__':
    main()
