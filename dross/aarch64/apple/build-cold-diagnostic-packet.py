#!/usr/bin/env python3
"""Build the fixed BEGIN/CHECK-only diagnostic packet; never execute hardware.

Base data and pinned Netstack3 sources must already be in this checkout's
cache. All actors, true init and the normal kernel are rebuilt from frozen Git.
CPU qualification and the final ELF audit are separate recorded consumers.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
COHORT = 'wifi-deny-progress'


def sha(path):
    with Path(path).open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ('work', 'cache', 'evidence'):
        ap.add_argument('--' + name, type=Path, required=True)
    ap.add_argument('--source-commit', required=True)
    a = ap.parse_args()
    work, cache, ev = (p.resolve() for p in (a.work, a.cache, a.evidence))
    assert work.is_relative_to(ROOT / 'target') and not work.exists()
    assert cache.is_relative_to(ROOT / 'target') and cache.is_dir()
    assert 'results' in ev.parts and 'target' not in ev.parts
    assert Path.cwd().resolve() == ROOT
    branch = subprocess.check_output(['git', 'branch', '--show-current'], text=True).strip()
    assert branch == 'webb3/29de41b819'
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    assert head == a.source_commit
    assert not subprocess.check_output(['git', 'status', '--porcelain'])
    work.mkdir(parents=True)
    ev.mkdir(parents=True, exist_ok=True)
    recipe = load('cold_recipe', HERE / 'prepare-native-driver-cohorts.py')
    native = load('cold_native_elf', HERE / 'native_elf.py')
    compact = load('cold_compact', ROOT / 'dross/rv64/module.py').compact
    for name, wanted in recipe.BASE_DATA.items():
        assert sha(cache / name) == wanted
    assert (cache / 'low-reference.conf').read_bytes() == recipe.LOW_SOURCE.read_bytes()
    sources = {}
    for item in subprocess.check_output(['git', 'ls-tree', '-rz', head]).split(b'\0'):
        if not item:
            continue
        meta, name = item.split(b'\t')
        mode, kind, blob = meta.split()
        assert kind == b'blob' and mode != b'120000'
        data = (ROOT / os.fsdecode(name)).read_bytes()
        assert hashlib.sha1(b'blob ' + str(len(data)).encode() + b'\0' + data).hexdigest() == blob.decode()
        sources[os.fsdecode(name)] = hashlib.sha256(data).hexdigest()
    record = dict(source=head, branch=branch, cwd=str(ROOT), sources=sources,
                  selected_prefix='BEGIN/CHECK only; no TOPOLOGY/PASSIVE1',
                  commands=[], hardware_actions=False)
    record['toolchains'] = {
        name: {tool: subprocess.check_output([tool, '--version'], cwd=cwd, text=True).strip()
               for tool in ('cargo', 'rustc')}
        for name, cwd in [('main', ROOT / 'dross'), ('netstack', ROOT / 'dross/netstack3')]}

    def save():
        (ev / 'build.json').write_text(json.dumps(record, indent=2) + '\n')

    def run(label, command, cwd=ROOT / 'dross', extra=None):
        env = dict(os.environ)
        for key in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'RUSTC_BOOTSTRAP',
                    'DROSS_A64_INIT', 'DROSS_A64_BUNDLE'):
            env.pop(key, None)
        env.update(extra or {})
        start = time.monotonic()
        with (ev / (label + '.log')).open('w') as log:
            result = subprocess.run(list(map(str, command)), cwd=cwd, env=env,
                                    stdout=log, stderr=subprocess.STDOUT)
        record['commands'].append(dict(label=label, argv=list(map(str, command)),
                                       cwd=str(cwd), env=extra or {}, status=result.returncode,
                                       seconds=time.monotonic() - start))
        save()
        assert result.returncode == 0, label

    flags = '-C link-arg=-zmax-page-size=4096'
    common = ['cargo', 'build', '--locked', '--offline', '--release', '--config',
              'profile.release.debug=0', '--target', 'aarch64-unknown-none']
    actors = work / 'actors-cargo'
    command = common + ['--target-dir', actors]
    for package, name in [('init', 'init'), ('dross-unixd', 'unixd'), ('fsd', 'fsd'),
                          ('dross-serviced', 'serviced'), ('apple-watchdog', 'apple-watchdog'),
                          ('apple-usbd', 'apple-usbd'), ('apple-mtp', 'apple-mtp'),
                          ('apple-pmgr', 'apple-pmgr'), ('apple-smc', 'apple-smc'),
                          ('pcid', 'apple-pcie-link')]:
        command += ['-p', package, '--bin', name]
    run('actors', command, extra={'RUSTFLAGS': flags})
    for name, manifest, features in [
        ('apple-pinctrl', 'user/apple-pinctrl/Cargo.toml', ['native']),
        ('apple-audio-cutoff-low-check', 'user/apple-audio/tools/cutoff-low-check/native/Cargo.toml', [])]:
        command = common + ['--target-dir', actors, '--manifest-path', ROOT / 'dross' / manifest, '--bin', name]
        if features:
            command += ['--features', ','.join(features)]
        run(name, command, extra={'RUSTFLAGS': flags})
    net = work / 'net-cargo'
    run('netd', common + ['--target-dir', net, '-p', 'oscar-netd', '--bin', 'unix-netd'],
        cwd=ROOT / 'dross/netstack3')  # Preserve the pinned solver/backend config.
    modules = work / 'modules'
    modules.mkdir()
    actor_info, depinfo = {}, {}
    own_head = Path(subprocess.check_output(['git', 'rev-parse', '--git-path', 'HEAD'], text=True).strip()).resolve()

    def dependencies(path, cwd):
        text = path.read_text().split('\n\n', 1)[0].replace('\\\n', ' ')
        found = {}
        for token in shlex.split(text.split(': ', 1)[1]):
            file = Path(token)
            file = (cwd / file if not file.is_absolute() else file).resolve()
            if not file.is_file():
                continue
            # Compiler inputs may use public toolchain/registry caches, never
            # another task's source/output checkout.
            if '/worktrees/' in str(file):
                assert file.is_relative_to(ROOT) or file == own_head, str(file)
            digest = sha(file)
            if file.is_relative_to(ROOT) and str(file.relative_to(ROOT)) in sources:
                assert sources[str(file.relative_to(ROOT))] == digest
            found[str(file)] = digest
        return found

    for name in recipe.modules_for((COHORT,)):
        raw = (net if name == 'unix-netd' else actors) / 'aarch64-unknown-none/release' / name
        data = compact(raw.read_bytes())
        (modules / name).write_bytes(data)
        actor_info[name] = dict(raw_sha256=sha(raw), compact=native.inspect(data))
        depinfo[name] = dependencies(raw.with_suffix('.d'), ROOT / ('dross/netstack3' if name == 'unix-netd' else 'dross'))
    record.update(actors=actor_info, compiler_dependencies=depinfo)
    sdk = {}
    for name, cwd, manifest in [('main', ROOT / 'dross', None),
                                ('pinctrl', ROOT / 'dross', ROOT / 'dross/user/apple-pinctrl/Cargo.toml'),
                                ('low', ROOT / 'dross', ROOT / 'dross/user/apple-audio/tools/cutoff-low-check/native/Cargo.toml'),
                                ('netstack', ROOT / 'dross/netstack3', None)]:
        cmd = ['cargo', 'metadata', '--locked', '--offline', '--format-version', '1']
        if manifest:
            cmd += ['--manifest-path', str(manifest)]
        data = subprocess.check_output(cmd, cwd=cwd)
        (ev / ('metadata-' + name + '.json')).write_bytes(data)
        packages = json.loads(data)['packages']
        sdk[name] = {}
        for package in packages:
            if package['name'] in ('dross-abi', 'dross-rt'):
                expected = ROOT / ('dross/abi/Cargo.toml' if package['name'] == 'dross-abi' else 'dross/user/rt/Cargo.toml')
                assert Path(package['manifest_path']).resolve() == expected
                sdk[name][package['name']] = dict(id=package['id'], manifest_path=str(expected), sha256=sha(expected))
        assert set(sdk[name]) == {'dross-abi', 'dross-rt'}
    record['SDK'] = sdk
    record['pinned_Fuchsia'] = {str(p.relative_to(ROOT)): json.loads(p.read_text())
                               for p in (ROOT / 'dross/netstack3/target/upstream').rglob('.oscar-source.json')}
    assert len(record['pinned_Fuchsia']) == 14
    kernel = work / 'normal-cargo'
    run('normal-kernel', ['cargo', 'build', '--locked', '--offline', '--release', '--config',
                        'profile.release.debug=0', '--target', 'aarch64-unknown-none-softfloat',
                        '--target-dir', kernel, '-p', 'dross'],
        extra={'DROSS_A64_INIT': str(modules / 'init'), 'RUSTFLAGS': flags})
    elf = kernel / 'aarch64-unknown-none-softfloat/release/dross'
    run('normal-image', ['python3', '-B', ROOT / 'dross/aarch64/image.py', elf, work / 'normal.Image'])
    image = (work / 'normal.Image').read_bytes()
    assert image.count((modules / 'init').read_bytes()) == 1
    assert b'DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1' in image
    for marker in (b'DROSS_COLD_PROGRESS_CPU_FIXTURE_V1', b'DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1',
                   b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED'):
        assert marker not in image
    fingerprints = list((kernel / 'aarch64-unknown-none-softfloat/release/.fingerprint').glob('dross-*/bin-dross.json'))
    assert len(fingerprints) == 1
    record['kernel_fingerprint'] = json.loads(fingerprints[0].read_text())
    assert json.loads(record['kernel_fingerprint']['features']) == []
    record['kernel_depinfo'] = dependencies(elf.with_suffix('.d'), ROOT / 'dross')
    assert record['kernel_depinfo'][str(modules / 'init')] == sha(modules / 'init')
    record.update(normal_ELF_sha256=sha(elf), normal_Image_sha256=sha(work / 'normal.Image'), embedded_init_sha256=sha(modules / 'init'))
    run('compose', ['python3', '-B', HERE / 'prepare-native-driver-cohorts.py', '--cache', cache,
                    '--modules', modules, '--image', work / 'normal.Image', '--out', work / 'packet',
                    '--evidence', ev / 'composition', '--cohort', COHORT], cwd=ROOT)
    for name, digest in sources.items():
        assert sha(ROOT / name) == digest, name
    assert not subprocess.check_output(['git', 'status', '--porcelain'])
    record.update(passed=True, packet=str(work / 'packet'))
    save()
    print(work / 'packet')


if __name__ == '__main__':
    main()
