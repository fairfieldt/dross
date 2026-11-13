#!/usr/bin/env python3
"""Build exact production init and qualify one-shot routing in CPU guests."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import selectors
import shlex
import struct
import subprocess
import time

ROOT = Path(__file__).resolve().parents[5]
BASE = 'c6c00e2b42dc86cc4854e7b9baee7de5f5f115ed'
PIN_BASE = '4800d8bbc50756636a0be3815e95040f0457d691'
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--work', type=Path, required=True)
parser.add_argument('--evidence', type=Path, required=True)
args = parser.parse_args()
work, evidence = args.work.resolve(), args.evidence.resolve()
assert work.is_relative_to(ROOT / 'target') and not work.exists()
assert 'results' in evidence.parts and 'target' not in evidence.parts and not evidence.exists()
work.mkdir(parents=True)
evidence.mkdir(parents=True)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def record(path):
    return {'path': str(path), 'bytes': path.stat().st_size, 'sha256': sha(path)}


def freeze():
    names = subprocess.check_output(['git', 'ls-files', '-z'], cwd=ROOT).split(b'\0')
    return {os.fsdecode(n): sha(ROOT / os.fsdecode(n)) for n in names if n and (ROOT / os.fsdecode(n)).is_file()}


before = freeze()
commands = []


def run(name, command, cwd=None, env=None, expected=0, marker=None):
    begin = time.monotonic()
    log = evidence / (name + '.log')
    with log.open('w') as out:
        result = subprocess.run(list(map(str, command)), cwd=cwd or ROOT / 'dross',
                                env=dict(os.environ, **(env or {})), stdout=out,
                                stderr=subprocess.STDOUT, timeout=180)
    commands.append({'name': name, 'argv': list(map(str, command)), 'cwd': str(cwd or ROOT / 'dross'),
                     'env': env or {}, 'status': result.returncode, 'expected': expected,
                     'seconds': time.monotonic() - begin, 'log_sha256': sha(log)})
    (evidence / 'commands.json').write_text(json.dumps(commands, indent=2) + '\n')
    assert result.returncode == expected and (marker is None or marker in log.read_text()), name


manifest = ROOT / 'dross/user/init/tools/platform-check/Cargo.toml'
cargo = ['cargo', 'build', '--offline', '--locked', '--release', '--config', 'profile.release.debug=0',
         '--target-dir', work / 'cargo']
run('host', ['cargo', 'test', '--offline', '--locked', '--manifest-path', manifest,
             '--target-dir', work / 'host', '--lib'], marker='5 passed; 0 failed')
for label, target in [('a64', 'aarch64-unknown-none'), ('rv', 'riscv64gc-unknown-none-elf'), ('x86', 'x86_64-unknown-none')]:
    run('init-' + label, cargo + ['--manifest-path', ROOT / 'dross/Cargo.toml', '-p', 'init',
                                 '--bin', 'init', '--target', target])
run('fixtures', cargo + ['--manifest-path', manifest, '--features', 'native', '--bins',
                        '--target', 'aarch64-unknown-none'])
modules = work / 'modules'
modules.mkdir()
for name in ['init', 'platform-cpu-check', 'bootstrap-transfer-check', 'broker-image-witness']:
    run('compact-' + name, ['python3', '-B', ROOT / 'dross/rv64/module.py',
                            work / 'cargo/aarch64-unknown-none/release' / name, modules / name])
run('kernel', cargo[:-1] + [work / 'kernel-cargo', '--manifest-path', ROOT / 'dross/Cargo.toml',
                          '-p', 'dross', '--features', 'audit-test', '--target', 'aarch64-unknown-none-softfloat'],
    env={'DROSS_A64_INIT': str(modules / 'init')})
image = work / 'kernel.Image'
run('image', ['python3', '-B', ROOT / 'dross/aarch64/image.py',
              work / 'kernel-cargo/aarch64-unknown-none-softfloat/release/dross', image])
assert image.read_bytes().count((modules / 'init').read_bytes()) == 1
fingerprints = []
for path in (work / 'kernel-cargo').rglob('bin-dross.json'):
    data = json.loads(path.read_text())
    assert json.loads(data['features']) == ['audit-test']
    fingerprints.append(data)
assert fingerprints

controls = {}
for name in ['old-init', 'alias-init', 'pinned-init']:
    directory = work / 'controls' / name
    (directory / 'src').mkdir(parents=True)
    for path in (ROOT / 'dross/user/init/src').glob('*.rs'):
        relative = str(path.relative_to(ROOT))
        if name in ['old-init', 'pinned-init']:
            source = BASE if name == 'old-init' else PIN_BASE
            result = subprocess.run(['git', 'show', source + ':' + relative], cwd=ROOT, capture_output=True)
            if result.returncode:
                continue  # routing.rs is absent in immutable c6c.
            text = result.stdout.decode()
        else:
            text = path.read_text()
            if path.name == 'routing.rs':
                needle = '    boot.handles.retain(|(_, raw)| *raw != handle);'
                assert text.count(needle) == 1
                text = text.replace(needle, '    // rejected control: raw aliases incorrectly retained')
        (directory / 'src' / path.name).write_text(text)
    if name == 'alias-init':
        # The current terminal module embeds this source configuration. Keep
        # that dependency in the current-source control; immutable controls
        # deliberately retain only their own historical source files.
        included = ROOT / 'dross/user/init/src/observed-held.conf'
        (directory / 'src' / included.name).write_bytes(included.read_bytes())
    dependencies = [('dross-rt', 'dross/user/rt'), ('dross-abi', 'dross/abi'),
                    ('acpi-tables', 'dross/acpi'), ('powerd', 'dross/user/powerd')]
    toml = '[package]\nname=' + json.dumps(name) + '\nversion="0.1.0"\nedition="2024"\n[workspace]\n[profile.release]\npanic="abort"\n'
    toml += '[features]\nnative=["dross-rt/runtime"]\n[[bin]]\nname=' + json.dumps(name) + '\npath="src/main.rs"\ntest=false\nbench=false\n[dependencies]\n'
    for package, path in dependencies:
        toml += package + '={path=' + json.dumps(str(ROOT / path)) + (',default-features=false' if package in ['powerd', 'dross-rt'] else '') + '}\n'
    if name in ['alias-init', 'pinned-init']:
        toml += '[lib]\npath="src/lib.rs"\n'
        host_module = 'routing.rs'
        if name == 'pinned-init':
            # Native control is exact immutable4800. The host control removes
            # only the new guard, keeping the current discriminating alias test.
            text = (ROOT / 'dross/user/init/src/routing.rs').read_text()
            start = text.index('    // main retains raw copies')
            end = text.index('    boot.handles.retain', start)
            host_module = 'pin-host-routing.rs'
            (directory / 'src' / host_module).write_text(text[:start] + text[end:])
        (directory / 'src/lib.rs').write_text('#![no_std]\n#[path="' + host_module + '"]mod routing;\n')
    (directory / 'Cargo.toml').write_text(toml)
    (directory / 'build.rs').write_text('fn main(){println!("cargo:rustc-link-arg-bins=-T' + str(ROOT / 'dross/user/user.ld') + '");}\n')
    controls[name] = {str(p.relative_to(directory)): sha(p) for p in directory.rglob('*') if p.is_file()}
    run('lock-' + name, ['cargo', 'generate-lockfile', '--offline', '--manifest-path', directory / 'Cargo.toml'])
    run('build-' + name, cargo + ['--manifest-path', directory / 'Cargo.toml', '--features', 'native', '--bin', name,
                                 '--target', 'aarch64-unknown-none'])
    run('compact-' + name, ['python3', '-B', ROOT / 'dross/rv64/module.py',
                            work / 'cargo/aarch64-unknown-none/release' / name, modules / name])
    if name in ['alias-init', 'pinned-init']:
        test = 'routing::tests::' + ('one_transfer_removes_all_raw_aliases_before_slot_reuse' if name == 'alias-init' else 'pinned_infrastructure_slots_and_raw_aliases_are_never_consumed')
        run(name + '-host-control', ['cargo', 'test', '--offline', '--locked', '--manifest-path', directory / 'Cargo.toml',
                                  '--target-dir', work / 'control-host', '--lib', test, '--', '--exact'], expected=101,
            marker='test result: FAILED. 0 passed; 1 failed')

spec = importlib.util.spec_from_file_location('dross_transfer_pack', ROOT / 'dross/rv64/pack.py')
packer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packer)
guests = []
for variant, cpus in [('init', 1), ('init', 4), ('old-init', 1), ('alias-init', 1), ('pinned-init', 1)]:
    name = variant + '-' + str(cpus)
    conf = work / (name + '.conf')
    text = 'native-check bootstrap-transfer-check 0 %role=reserved @!resource/system=forbidden @resource/system=system\n'
    if variant == 'init':
        text += 'native-check platform-cpu-check 0 @module/init-under-test=module/init-under-test @module/platform-cpu-check=module/self\n'
    route = ' %route=duplicate' if variant == 'old-init' else ''
    text += 'native-check bootstrap-transfer-check 0 @module/init-under-test=module/init-under-test @module/bootstrap-transfer-check=module/self @module/broker-image-witness=module/broker-image @resource/system=system' + route + '\nreboot\n'
    conf.write_text(text)
    bundle = work / (name + '.bundle')
    selected = [('init', modules / 'init'), ('init-under-test', modules / variant),
                ('platform-cpu-check', modules / 'platform-cpu-check'),
                ('bootstrap-transfer-check', modules / 'bootstrap-transfer-check'),
                ('broker-image-witness', modules / 'broker-image-witness'), ('init.conf', conf)]
    packer.pack(bundle, selected, include_entropy=False)
    raw = bundle.read_bytes()
    assert raw[:8] == b'DROSSRV1' and struct.unpack_from('<Q', raw, 8)[0] == len(selected) + 1
    for i in range(len(selected)):
        off, size = struct.unpack_from('<QQ', raw, 16 + i * 80 + 64)
        assert raw[off:off + size] == selected[i][1].read_bytes()
    command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host',
               '-smp', str(cpus), '-m', '512M', '-kernel', str(image), '-initrd', str(bundle),
               '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    start = time.monotonic()
    output = bytearray()
    log = evidence / (name + '-serial.log')
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, log.open('wb') as out:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        try:
            while time.monotonic() - start < 30:
                if selector.select(.1):
                    chunk = os.read(child.stdout.fileno(), 65536)
                    if chunk:
                        output.extend(chunk)
                        out.write(chunk)
                        out.flush()
                    elif child.poll() is not None:
                        break
                if child.poll() is not None:
                    break
        finally:
            if child.poll() is None:
                child.kill()
            status = child.wait()
            selector.close()
    text = output.decode(errors='replace')
    checks = {'no_kernel_panic': 'panic on cpu' not in text,
              'actual_cached_System': 'actual production init refused cached System move; real reuse and real System authority remain live PASS' in text,
              'pinned_raw_aliases': 'pinned System/ioport raw aliases refused before mutation; actual slot reuse preserves System authority and inert I/O-slot liveness PASS' in text,
              'broker_image': 'actual broker duplicated its cached image before moving that image in the bootstrap PASS' in text,
              'slot_reuse': 'actual slot reuse leaves neither bootstrap name nor raw alias; rights unchanged PASS' in text}
    if variant == 'init':
        checks.update({'production_move': 'preparation/send/spawn failures close owned move while init lives; ordinary duplicates/services unchanged PASS' in text,
                       'legacy_platform': 'actual new init49outer+32inner=80local, all32 forwarded rights/types/data and last outer module verified PASS' in text,
                       'all_transfer': 'transfer CPU: PASS; inert descriptors only' in text,
                       'shutdown': 'aarch64: shutdown (success)' in text, 'exit0': status == 0,
                       'actual_System_exit': 'system: exit requested by init with code 0' in text,
                       'no_fixture_panic': 'bootstrap-transfer-check: panic:' not in text,
                       'two_consumed_refusals': text.count('no unambiguous bootstrap handle hardware/') >= 4})
    else:
        checks.update({'rejected': 'transfer CPU: PASS; inert descriptors only' not in text,
                       'expected_assertion': 'bootstrap-transfer-check: panic:' in text,
                       'shutdown_failure': 'aarch64: shutdown (failure)' in text})
        if variant == 'old-init':
            checks['old_duplicate_only_refusal'] = 'first one-shot descriptor missing' in text
            checks['original_route_attempted'] = 'no free end of channel hardware/once and no handle of that name' in text
        if variant == 'pinned-init':
            checks['reserved_slot_control'] = 'cached System slot moved' in text
    item = {'variant': variant, 'cpus': cpus, 'command': command, 'status': status,
            'seconds': time.monotonic() - start, 'checks': checks, 'passed': all(checks.values()),
            'log_sha256': sha(log), 'bundle': record(bundle), 'config': conf.read_text()}
    guests.append(item)
    (evidence / 'guests.json').write_text(json.dumps(guests, indent=2) + '\n')
    assert item['passed'], name

depinfo = {'workspace': {}, 'generated': {}, 'external': {}, 'unresolved': [], 'relative_tokens': 0}
for dep in work.rglob('*.d'):
    text = dep.read_text(errors='replace').split('\n\n', 1)[0].replace('\\\n', ' ')
    if ': ' not in text:
        continue
    cwd = ROOT / 'dross'
    spelling = str(dep)
    if any(s in spelling for s in ['old_init', 'old-init-']):
        cwd = work / 'controls/old-init'
    elif any(s in spelling for s in ['alias_init', 'alias-init-']):
        cwd = work / 'controls/alias-init'
    elif any(s in spelling for s in ['pinned_init', 'pinned-init-']):
        cwd = work / 'controls/pinned-init'
    elif any(s in spelling for s in ['init_platform_check', 'init-platform-check', 'platform_cpu_check', 'bootstrap_transfer_check', 'broker_image_witness']):
        cwd = ROOT / 'dross/user/init/tools/platform-check'
    for raw in shlex.split(text.split(': ', 1)[1]):
        path = Path(raw)
        if not path.is_absolute():
            depinfo['relative_tokens'] += 1
            path = cwd / path
        path = path.resolve()
        if not path.is_file():
            depinfo['unresolved'].append({'depfile': str(dep), 'path': str(path)})
            continue
        if path.is_relative_to(work):
            depinfo['generated'][str(path.relative_to(work))] = sha(path)
        elif path.is_relative_to(ROOT):
            key = str(path.relative_to(ROOT))
            depinfo['workspace'][key] = sha(path)
            assert before.get(key) == sha(path), key
        else:
            depinfo['external'][str(path)] = sha(path)
assert not depinfo['unresolved'], depinfo['unresolved'][:10]
after = freeze()
assert before == after
(evidence / 'sources.json').write_text(json.dumps(before, indent=2) + '\n')
(evidence / 'depinfo.json').write_text(json.dumps(depinfo, indent=2) + '\n')
result = {'passed': True, 'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT).decode().strip(),
          'sources_sha256': sha(evidence / 'sources.json'), 'source_changes': [], 'commands': commands,
          'guests': guests, 'controls': controls, 'kernel_features': ['audit-test'],
          'production_init': record(modules / 'init'), 'kernel': record(image),
          'scope': 'Actual native process/channel/handle routing with exact production init, inert RO descriptors and fake System channel for tested children. No device/MMIO/audio/118/physical owner operation.'}
(evidence / 'acceptance.json').write_text(json.dumps(result, indent=2) + '\n')
print(json.dumps({'passed': True, 'evidence': str(evidence)}))
