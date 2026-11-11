#!/usr/bin/env python3
"""Common RAM asset CPU/native gates. No GPU/USB/physical disk or SDK use."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import tarfile
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument('--work', type=Path, required=True)
parser.add_argument('--evidence', type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
crate = root / 'dross/user/rv-storage'
work, evidence = args.work.resolve(), args.evidence.resolve()
if not work.is_relative_to(root / 'target'):
    raise SystemExit('work must be in this checkout target/')
work.mkdir(parents=True, exist_ok=True)
evidence.mkdir(parents=True, exist_ok=False)
e2fs = Path(shutil.which('mke2fs') or '/opt/homebrew/opt/e2fsprogs/sbin/mke2fs').parent
environment = {'PATH': str(e2fs) + os.pathsep + os.environ['PATH']}
sources = sorted({p for folder in ['kernel', 'abi', 'bootinfo', 'pmm', 'acpi', 'user/rt', 'user/init', 'user/rv-storage', 'user/fsd', 'user/serviced']
                  for p in (root / 'dross' / folder).rglob('*') if p.is_file() and 'target' not in p.parts
                  and (p.suffix in ['.rs', '.py', '.c', '.h', '.ld', '.S'] or p.name == 'Cargo.toml')}
                 | {root / 'dross/user/rv-desktop/src/assets.rs', root / 'dross/rv64/quake_assets.py', root / 'dross/Cargo.lock'})
manifest = {'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
            'sources': {str(p.relative_to(root)): sha(p) for p in sources}, 'commands': [], 'guests': [],
            'gpu_operations': 0, 'physical_or_usb_writes': 0, 'private_assets_used': False}


def save():
    (evidence / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')


def run(name, command, env=None):
    env = env or {}
    with (evidence / (name + '.log')).open('w') as log:
        result = subprocess.run(command, cwd=root / 'dross', env={**os.environ, **environment, **env}, stdout=log, stderr=subprocess.STDOUT)
    manifest['commands'].append({'name': name, 'command': command, 'environment': {**environment, **env}, 'returncode': result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + '.log')).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


harness = work / 'harness'
(harness / 'src').mkdir(parents=True, exist_ok=True)
(work / 'inputs').mkdir(exist_ok=True)
(harness / 'Cargo.toml').write_text(f'''[package]
name="ram-assets-check"
version="0.1.0"
edition="2024"
autobins=false
[workspace]
[dependencies]
dross-rt={{path="{root / 'dross/user/rt'}"}}
dross-abi={{path="{root / 'dross/abi'}"}}
rv-storage={{path="{crate}"}}
sha2={{version="0.10",default-features=false}}
[[bin]]
name="ram-assets-fixture"
path="{crate / 'fixtures/ram_assets_native.rs'}"
test=false
bench=false
[profile.release]
panic="abort"
debug=0
''')
(harness / 'src/lib.rs').write_text(f'''#![no_std]
#![allow(dead_code)]
extern crate alloc;
#[path="{root / 'dross/user/rv-desktop/src/assets.rs'}"] mod rv_adapter;
''')
(harness / 'build.rs').write_text(f'''fn main() {{
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("none") {{
        println!("cargo:rustc-link-arg-bins=-T{root / 'dross/user/user.ld'}");
    }}
}}
''')
run('lock', ['cargo', 'generate-lockfile', '--offline', '--manifest-path', str(harness / 'Cargo.toml')])
common = ['--locked', '--offline', '--manifest-path', str(harness / 'Cargo.toml'), '--target-dir', str(work / 'cargo')]
production = ['--locked', '--offline', '--manifest-path', str(root / 'dross/Cargo.toml'), '--target-dir', str(work / 'cargo')]
run('storage-host-tests', ['cargo', 'test', *production, '-p', 'rv-storage', '--lib'])
for tag, target in [('a64', 'aarch64-unknown-none'), ('rv64', 'riscv64gc-unknown-none-elf')]:
    run(tag + '-adapter', ['cargo', 'check', *common, '--target', target, '--lib'])
    run(tag + '-coordinator', ['cargo', 'build', *production, '--release', '--config', 'profile.release.debug=0',
                              '--target', target, '-p', 'rv-storage', '--bin', 'ram-assets'])
run('native-fixture', ['cargo', 'build', *common, '--release', '--target', 'aarch64-unknown-none', '--bin', 'ram-assets-fixture'])
for package in ['fsd', 'serviced', 'init']:
    run(package + '-build', ['cargo', 'build', *production, '--release', '--config', 'profile.release.debug=0',
                            '--target', 'aarch64-unknown-none', '-p', 'dross-serviced' if package == 'serviced' else package, '--bin', package])

modules = {}
for name in ['init', 'fsd', 'serviced', 'ram-assets', 'ram-assets-fixture']:
    source = work / ('cargo/aarch64-unknown-none/release/' + name)
    target = work / ('inputs/' + name)
    run(name + '-module', ['python3', str(root / 'dross/rv64/module.py'), str(source), str(target)])
    modules[name] = target
run('kernel-build', ['cargo', 'build', *production, '--release', '--config', 'profile.release.debug=0',
                     '--target', 'aarch64-unknown-none-softfloat', '-p', 'dross'], {'DROSS_A64_INIT': str(modules['init'])})
image = work / 'inputs/guest.Image'
run('kernel-image', ['python3', str(root / 'dross/aarch64/image.py'), str(work / 'cargo/aarch64-unknown-none-softfloat/release/dross'), str(image)])

pak = b'PACK\x0c\0\0\0\0\0\0\0readonly native RAM asset fixture\n'
data = work / 'pak'
data.mkdir(exist_ok=True)
(data / 'pak0.pak').write_bytes(pak)
asset = work / 'inputs/quake-assets.ext4'
run('asset-image', ['python3', '-c', f'import sys;sys.path.insert(0,{str(root / "dross/rv64")!r});import quake_assets;quake_assets.build({str(data)!r},{str(asset)!r})'])
sys.path.insert(0, str(root / 'dross/rv64'))
import quake_assets
from pack import pack


def rootfs(path, data):
    with tarfile.open(path, 'w') as archive:
        entry = tarfile.TarInfo('root/quake/id1/pak0.pak')
        entry.size = len(data)
        archive.addfile(entry, io.BytesIO(data))


root_archive = work / 'rootfs.tar'
rootfs(root_archive, pak)
old_path = os.environ['PATH']
os.environ['PATH'] = environment['PATH']
try:
    manifest['pak_identity'] = quake_assets.verify_pak(asset, root_archive)
    rootfs(root_archive, pak + b'wrong')
    try:
        quake_assets.verify_pak(asset, root_archive)
        raise AssertionError('mismatched rootfs PAK accepted')
    except ValueError:
        pass
    rootfs(root_archive, pak)
    bad = work / 'bad.ext4'
    shutil.copyfile(asset, bad)
    metadata = json.loads(asset.with_suffix('.json').read_text())
    metadata['files']['id1/pak0.pak']['sha256'] = '0' * 64
    bad.with_suffix('.json').write_text(json.dumps(metadata))
    try:
        quake_assets.verify_pak(bad, root_archive)
        raise AssertionError('incorrect actual-image PAK metadata accepted')
    except ValueError:
        pass
    metadata = json.loads(asset.with_suffix('.json').read_text())
    bad.with_suffix('.json').write_text(json.dumps(metadata))
    with bad.open('r+b') as stream:
        stream.seek(0)
        stream.write(b'x')
    try:
        quake_assets.verify_pak(bad, root_archive)
        raise AssertionError('changed image accepted under old JSON')
    except ValueError:
        pass
    bad.unlink()
    bad.with_suffix('.json').unlink()
    manifest['pak_identity_negative_checks'] = ['rootfs mismatch', 'actual image PAK vs JSON mismatch', 'image hash mismatch']
finally:
    os.environ['PATH'] = old_path
modules['quake-assets'] = asset
manifest['inputs'] = {name: {'bytes': p.stat().st_size, 'sha256': sha(p)} for name, p in modules.items()}
manifest['inputs']['kernel'] = {'bytes': image.stat().st_size, 'sha256': sha(image)}


def guest(scenario):
    directory = work / scenario
    directory.mkdir(exist_ok=False)
    conf = directory / 'init.conf'
    conf.write_text('native-check ram-assets-fixture 0 ' + ' '.join('@module/' + name + '=module/' + name for name in ['ram-assets', 'fsd', 'serviced', 'ram-assets-fixture', 'quake-assets']) + f' %case={scenario}\nreboot\n')
    (evidence / (scenario + '-init.conf')).write_text(conf.read_text())
    bundle = directory / 'modules'
    pack(bundle, [*modules.items(), ('init.conf', conf)])
    command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host', '-smp', '8', '-m', '2G',
               '-kernel', str(image), '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    output = bytearray()
    running = False
    started = time.monotonic()
    positive = scenario == 'positive'
    marker = ('actual fsd/broker, two clients, read-only/write denial/traversal, immutable image and checked stop PASS' if positive else scenario + ' retained without stop ACK PASS')
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, (evidence / (scenario + '-serial.log')).open('wb') as log:
        select = selectors.DefaultSelector()
        select.register(child.stdout, selectors.EVENT_READ)
        try:
            while time.monotonic() - started < 50:
                if select.select(.05):
                    chunk = os.read(child.stdout.fileno(), 65536)
                    if chunk:
                        output.extend(chunk); log.write(chunk); log.flush()
                text = output.decode(errors='replace')
                if any(bad in text for bad in ['panicked at', 'panic on cpu', 'panic:']): break
                if not positive and marker in text:
                    running = child.poll() is None
                    break
                if child.poll() is not None: break
            if positive: status = child.wait(timeout=3)
        finally:
            if child.poll() is None: child.terminate()
            try: status = child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                child.kill(); status = child.wait()
            select.close()
    text = output.decode(errors='replace')
    checks = {'native_marker': marker in text, 'no_panic': not any(bad in text for bad in ['panicked at', 'panic on cpu', 'panic:']), 'host_image_unchanged': sha(asset) == manifest['inputs']['quake-assets']['sha256']}
    if positive:
        checks.update(two_restricted_readers=text.count('restricted reader readonly/traversal PASS') == 2,
                      controlled_stop='fsd exited0 and block worker joined; stopped' in text,
                      client_exit='ram-assets-fixture exited with Ok(0)' in text,
                      native_shutdown='aarch64: shutdown (success)' in text and status == 0)
    else:
        checks.update(guest_alive=running, no_ack='fsd exited0 and block worker joined; stopped' not in text,
                      custody_retained='stop unproved' in text,
                      no_system_exit='system: exit requested' not in text)
    result = {'scenario': scenario, 'command': command, 'bundle_sha256': sha(bundle), 'checks': checks,
              'passed': all(checks.values()), 'elapsed_seconds': time.monotonic() - started}
    manifest['guests'].append(result); save(); print(scenario, json.dumps(result), flush=True)
    if not result['passed']:
        print(text[-18000:], flush=True); raise SystemExit(1)


for scenario in ['positive', 'fsd-exit', 'join-timeout']:
    guest(scenario)
run('format', ['rustfmt', '--edition', '2024', '--config', 'skip_children=true', '--check', str(crate / 'src/assets.rs'),
               str(crate / 'src/bin/ram-assets.rs'), str(crate / 'fixtures/ram_assets_native.rs'), str(root / 'dross/user/rv-desktop/src/assets.rs')])
run('diff-check', ['git', 'diff', '--check', '--', str(crate), str(root / 'dross/user/rv-desktop/src/assets.rs'), str(root / 'dross/rv64/quake_assets.py')])
manifest['sources_after'] = {p: sha(root / p) for p in manifest['sources']}
manifest['changed_sources'] = [p for p, before in manifest['sources'].items() if manifest['sources_after'][p] != before]
manifest['passed'] = not manifest['changed_sources'] and all(g['passed'] for g in manifest['guests'])
save(); print(json.dumps({'passed': manifest['passed'], 'gpu_operations': 0}), flush=True)
raise SystemExit(0 if manifest['passed'] else 1)
