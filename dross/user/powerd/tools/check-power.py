#!/usr/bin/env python3
"""Shared power foundation/actual native-process gates; no hardware or sleep."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import subprocess
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument('--work', required=True, type=Path)
parser.add_argument('--evidence', required=True, type=Path)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
crate = root / 'dross/user/powerd'
work, evidence = args.work.resolve(), args.evidence.resolve()
if not work.is_relative_to(root / 'target'):
    raise SystemExit('work must be in this checkout target/')
work.mkdir(parents=True, exist_ok=True)
evidence.mkdir(parents=True, exist_ok=False)
inputs = work / 'inputs'
inputs.mkdir(exist_ok=True)
sources = sorted({p for directory in ['user/powerd', 'user/apple-smc', 'user/rt', 'user/system-pmcheck', 'user/acpid', 'abi', 'kernel', 'bootinfo', 'pmm', 'acpi']
                  for p in (root / 'dross' / directory).rglob('*') if p.is_file()
                  and (p.suffix in ['.rs', '.py', '.ld', '.S'] or p.name in ['Cargo.toml', 'POWER.md'])}
                 | {root / 'dross/Cargo.lock', root / 'dross/protocol/schema.def', root / 'dross/Cargo.toml'})
manifest = {'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
            'rustc': subprocess.check_output(['rustc', '-vV'], text=True),
            'sources': {str(p.relative_to(root)): sha(p) for p in sources}, 'commands': [],
            'hardware_calls': 0, 'pmgr_writes': 0, 'gpu_calls': 0, 'actual_sleep': False,
            'scope': 'CPU models + actual native powerd process with fixed-data SMC protocol test peer'}


def save():
    (evidence / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')


def run(name, command, env=None):
    env = env or {}
    with (evidence / (name + '.log')).open('w') as log:
        result = subprocess.run(command, cwd=root / 'dross', env={**os.environ, **env}, stdout=log, stderr=subprocess.STDOUT)
    manifest['commands'].append({'name': name, 'command': command, 'environment': env, 'status': result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + '.log')).read_text()[-12000:], flush=True)
        raise SystemExit(result.returncode)


common = ['--locked', '--offline', '--target-dir', str(work / 'cargo')]
run('power-host', ['cargo', 'test', *common, '-p', 'powerd', '--lib', '--no-default-features'])
run('deck-regression', ['cargo', 'test', *common, '-p', 'system-pmcheck', '--lib'], {'RUSTFLAGS': ''})
run('native-aarch64', ['cargo', 'build', *common, '--release', '--config', 'profile.release.debug=0',
                         '--target', 'aarch64-unknown-none', '-p', 'powerd', '-p', 'apple-smc'])
run('rv64-power', ['cargo', 'build', *common, '--release', '--config', 'profile.release.debug=0',
                   '--target', 'riscv64gc-unknown-none-elf', '-p', 'powerd'])
run('x86-power', ['cargo', 'build', *common, '--release', '--config', 'profile.release.debug=0',
                  '--target', 'x86_64-unknown-none', '-p', 'powerd'])
run('deck-native', ['cargo', 'check', *common, '--target', 'x86_64-unknown-none', '-p', 'system-pmcheck', '-p', 'deck-power'])
for name in ['powerd', 'apple-smc']:
    run(name + '-module', ['python3', str(root / 'dross/rv64/module.py'),
                          str(work / 'cargo/aarch64-unknown-none/release' / name), str(inputs / name)])

harness = work / 'harness'
harness.mkdir(exist_ok=True)
(harness / 'Cargo.toml').write_text(f'''[package]
name="power-native-check"
version="0.1.0"
edition="2024"
autobins=false
[workspace]
[dependencies]
powerd={{path="{crate}",default-features=false}}
dross-rt={{path="{root / 'dross/user/rt'}"}}
dross-abi={{path="{root / 'dross/abi'}"}}
[[bin]]
name="power-native-check"
path="{crate / 'fixtures/native.rs'}"
test=false
bench=false
[profile.release]
panic="abort"
debug=0
''')
(harness / 'build.rs').write_text(f'''fn main(){{
 println!("cargo:rustc-link-arg-bins=-T{root / 'dross/user/user.ld'}");
 println!("cargo:rerun-if-env-changed=POWERD_TEST_IMAGE");
}}
''')
run('fixture-lock', ['cargo', 'generate-lockfile', '--offline', '--manifest-path', str(harness / 'Cargo.toml')])
run('fixture-build', ['cargo', 'build', *common, '--manifest-path', str(harness / 'Cargo.toml'), '--release', '--target', 'aarch64-unknown-none'],
    {'POWERD_TEST_IMAGE': str(inputs / 'powerd')})
fixture = inputs / 'fixture'
run('fixture-module', ['python3', str(root / 'dross/rv64/module.py'), str(work / 'cargo/aarch64-unknown-none/release/power-native-check'), str(fixture)])
run('kernel-build', ['cargo', 'build', *common, '--release', '--config', 'profile.release.debug=0',
                      '--target', 'aarch64-unknown-none-softfloat', '-p', 'dross', '--features', 'audit-test'],
    {'DROSS_A64_INIT': str(fixture)})
image = inputs / 'guest.Image'
run('kernel-image', ['python3', str(root / 'dross/aarch64/image.py'), str(work / 'cargo/aarch64-unknown-none-softfloat/release/dross'), str(image)])
manifest['artifacts'] = {str(p.relative_to(work)): {'sha256': sha(p), 'bytes': p.stat().st_size} for p in inputs.iterdir() if p.is_file()}
manifest['sources_after_build'] = {str(p.relative_to(root)): sha(p) for p in sources}
manifest['changed_during_build'] = [p for p, before in manifest['sources'].items() if manifest['sources_after_build'][p] != before]
save()

command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host', '-smp', '8', '-m', '2G',
           '-kernel', str(image), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
manifest['guest_command'] = command
save()
started = time.monotonic()
output = bytearray()
with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as guest, (evidence / 'native-serial.log').open('wb') as log:
    select = selectors.DefaultSelector()
    select.register(guest.stdout, selectors.EVENT_READ)
    try:
        while time.monotonic() - started < 40:
            if select.select(.1):
                chunk = os.read(guest.stdout.fileno(), 65536)
                if chunk:
                    output.extend(chunk); log.write(chunk); log.flush()
                elif guest.poll() is not None:
                    break
            if b'panicked at' in output or b'panic on cpu' in output:
                break
            if guest.poll() is not None:
                break
    finally:
        if guest.poll() is None:
            guest.terminate()
        try:
            status = guest.wait(timeout=3)
        except subprocess.TimeoutExpired:
            guest.kill(); status = guest.wait()
        select.close()
text = output.decode(errors='replace')
markers = ['actual service state/units/Describe and split suspend authority PASS',
           'attached capability closed; malformed peer isolated; other endpoint live PASS',
           'actual source peer close gives unavailable, service retained, no sleep PASS',
           'native process/transport PASS; no M2 hardware or sleep acceptance']
checks = {m: m in text for m in markers}
checks.update({'guest_exit0': status == 0, 'cpu_shutdown': 'aarch64: shutdown (success)' in text,
               'no_panic': not any(s in text for s in ['panicked at', 'panic on cpu']),
               'source_inputs_stable': not manifest['changed_during_build']})
result = {'passed': all(checks.values()), 'checks': checks, 'status': status, 'elapsed_seconds': time.monotonic() - started,
          'hardware_calls': 0, 'actual_sleep': False}
(evidence / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
print(json.dumps(result, indent=2), flush=True)
raise SystemExit(0 if result['passed'] else 1)
