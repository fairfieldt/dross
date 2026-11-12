#!/usr/bin/env python3
"""Build a fixed diagnostic from a source-selected qualified own-cache donor.

The Image and ten unaffected actors retain their exact qualified bytes. Rebuild
PMGR, pinctrl and the caller, including the new Git source marker. No hardware.
"""
import argparse
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import time
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
DONOR = 'ed9dbe05e44549723bd5f1bd6595d59490505ff5'
HASHES = {'kernel.Image': '4bb61df689f2482fcc782e71d48ba949b1ff75ee9104b6264711a6122cbdf637',
          'wifi-deny-progress.bundle': 'fd20a8f7095ecf051f86b849bb5eea579e9d62d494735904c4233d6904e6b301',
          'manifest.json': '7728a885a3378a798e3226b0db5a1b28003d50219c442158fe054e894b7b1ae5'}
REBUILD = {'apple-pmgr', 'apple-pinctrl', 'apple-pcie-link'}
COHORT = 'wifi-topology-progress'


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('donor', 'work', 'evidence'):
        p.add_argument('--' + name, type=Path, required=True)
    p.add_argument('--source-commit', required=True)
    a = p.parse_args()
    donor, work, ev = (v.resolve() for v in (a.donor, a.work, a.evidence))
    assert Path.cwd() == ROOT
    assert subprocess.check_output(['git', 'branch', '--show-current'], text=True).strip() == 'webb3/29de41b819'
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    assert head == a.source_commit and not subprocess.check_output(['git', 'status', '--porcelain'])
    assert donor.is_relative_to(ROOT / 'target') and donor.is_dir()
    assert work.is_relative_to(ROOT / 'target') and not work.exists()
    assert 'results' in ev.parts and 'target' not in ev.parts
    for name, digest in HASHES.items():
        assert sha(donor / name) == digest
    old = json.loads((donor / 'manifest.json').read_text())
    assert old['source'] == DONOR
    b = old['full_provenance']
    checker = load('topology_donor_checker', HERE / 'check-cold-diagnostic-packet.py')
    donor_cohort = next(iter(old['cohorts']))
    checker.check((donor / 'kernel.Image').read_bytes(), (donor / (donor_cohort + '.bundle')).read_bytes(), old)
    parts = checker.members((donor / (donor_cohort + '.bundle')).read_bytes())
    recipe = load('topology_recipe', HERE / 'prepare-native-driver-cohorts.py')
    compact = load('topology_compact', ROOT / 'dross/rv64/module.py').compact
    native = load('topology_elf', HERE / 'native_elf.py')
    pack = load('topology_pack', ROOT / 'dross/rv64/pack.py')
    work.mkdir(parents=True)
    ev.mkdir(parents=True, exist_ok=True)
    sources = {}
    for item in subprocess.check_output(['git', 'ls-tree', '-rz', head]).split(b'\0'):
        if not item:
            continue
        meta, path = item.split(b'\t')
        mode, kind, blob = meta.split()
        assert kind == b'blob' and mode != b'120000'
        data = (ROOT / os.fsdecode(path)).read_bytes()
        assert hashlib.sha1(b'blob ' + str(len(data)).encode() + b'\0' + data).hexdigest() == blob.decode()
        sources[os.fsdecode(path)] = hashlib.sha256(data).hexdigest()
    record = dict(source=head, cwd=str(ROOT), sources=sources, commands=[], hardware_actions=False,
                  selected_prefix=recipe.diagnostic_contract(COHORT)['cold_syscall_prefix'],
                  qualified_donor=dict(source=DONOR, files=HASHES), SDK=copy.deepcopy(b['SDK']),
                  toolchains={'rebuilt': {n: subprocess.check_output([n, '--version'], text=True).strip()
                                         for n in ('cargo', 'rustc')}, 'reused': b['toolchains']},
                  pinned_Fuchsia=b['pinned_Fuchsia'])
    oldroot = Path(b['cwd'])
    reuse = {}

    def qualify(label, dependencies):
        checked, inherited, init = {}, {}, {}
        for name, digest in dependencies.items():
            path = Path(name)
            relative = str(path.relative_to(oldroot)) if path.is_relative_to(oldroot) else None
            if relative in b['sources']:
                assert sources.get(relative) == digest, (label, relative)
                checked[relative] = digest
            elif label == 'kernel' and name.endswith('/modules/init'):
                assert hashlib.sha256(parts['init']).hexdigest() == digest
                init[name] = digest
            else:
                # Qualified donor bytes preserve these exact historical public
                # or generated inputs. Do not call missing caches fresh checks.
                inherited[name] = digest
        assert checked
        reuse[label] = dict(checked_current_Git_inputs=checked,
                            qualified_historical_inputs=inherited, identical_embedded_init=init)

    names = recipe.modules_for((COHORT,))
    for name in set(names) - REBUILD:
        qualify(name, b['compiler_dependencies'][name])
    qualify('kernel', b['kernel_depinfo'])
    # Generated Netstack3 inputs keep the donor's pinned archives and exact
    # generator/patch/toolchain/Cargo source, without refetching public copies.
    generators = {name: digest for name, digest in b['sources'].items()
                  if name.startswith('dross/netstack3/') or name in (
                      'dross/Cargo.toml', 'dross/Cargo.lock', 'dross/.cargo/config.toml',
                      'dross/kernel/Cargo.toml', 'dross/rust-toolchain.toml')}
    assert all(sources.get(name) == digest for name, digest in generators.items())
    record['reuse_qualification'] = dict(passed=True, donor_source=DONOR, inputs=reuse,
                                        unchanged_generators=generators,
                                        scope='Exact donor bytes; current Git source checks plus explicitly carried historical inputs, not new compiler executions.')

    def save():
        (ev / 'build.json').write_text(json.dumps(record, indent=2) + '\n')

    def run(label, cmd, cwd=ROOT / 'dross'):
        env = dict(os.environ)
        for key in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'RUSTC_BOOTSTRAP', 'DROSS_A64_INIT', 'DROSS_A64_BUNDLE'):
            env.pop(key, None)
        env['RUSTFLAGS'] = '-C link-arg=-zmax-page-size=4096'
        start = time.monotonic()
        with (ev / (label + '.log')).open('w') as log:
            r = subprocess.run(list(map(str, cmd)), cwd=cwd, env=env, stdout=log, stderr=subprocess.STDOUT)
        record['commands'].append(dict(label=label, argv=list(map(str, cmd)), cwd=str(cwd),
                                       RUSTFLAGS=env['RUSTFLAGS'], status=r.returncode, seconds=time.monotonic() - start))
        save()
        assert r.returncode == 0, label

    target = work / 'cargo'
    common = ['cargo', 'build', '--locked', '--offline', '--release', '--config', 'profile.release.debug=0',
              '--target', 'aarch64-unknown-none', '--target-dir', target]
    run('pmgr-caller', common + ['-p', 'apple-pmgr', '--bin', 'apple-pmgr', '-p', 'pcid', '--bin', 'apple-pcie-link'])
    run('pinctrl', common + ['--manifest-path', ROOT / 'dross/user/apple-pinctrl/Cargo.toml',
                           '--features', 'native', '--bin', 'apple-pinctrl'])
    modules = work / 'modules'
    modules.mkdir()
    actor_info, depinfo = {}, copy.deepcopy(b['compiler_dependencies'])
    own_head = Path(subprocess.check_output(['git', 'rev-parse', '--git-path', 'HEAD'], text=True).strip()).resolve()
    for name in names:
        if name in REBUILD:
            raw = target / 'aarch64-unknown-none/release' / name
            parts[name] = bytes(compact(raw.read_bytes()))
            entries = {}
            text = raw.with_suffix('.d').read_text().split('\n\n', 1)[0].replace('\\\n', ' ')
            for token in shlex.split(text.split(': ', 1)[1]):
                path = Path(token)
                path = ((ROOT / 'dross') / path if not path.is_absolute() else path).resolve()
                if not path.is_file():
                    continue
                if '/worktrees/' in str(path):
                    assert path.is_relative_to(ROOT) or path == own_head
                digest = sha(path)
                if path.is_relative_to(ROOT) and str(path.relative_to(ROOT)) in sources:
                    assert sources[str(path.relative_to(ROOT))] == digest
                entries[str(path)] = digest
            depinfo[name] = entries
            raw_digest = sha(raw)
        else:
            assert hashlib.sha256(parts[name]).hexdigest() == old['native_ELFs'][name]['sha256']
            raw_digest = b['actors'][name]['raw_sha256']
        (modules / name).write_bytes(parts[name])
        actor_info[name] = dict(raw_sha256=raw_digest, compact=native.inspect(parts[name]),
                                action='rebuilt' if name in REBUILD else 'qualified exact-byte reuse')
    source_id = bytes.fromhex(head) + b'AMW1' + bytes(8)
    assert source_id in parts['apple-pmgr']
    record.update(actors=actor_info, compiler_dependencies=depinfo,
                  kernel_depinfo=b['kernel_depinfo'], kernel_fingerprint=b['kernel_fingerprint'],
                  normal_ELF_sha256=b['normal_ELF_sha256'], normal_Image_sha256=HASHES['kernel.Image'],
                  embedded_init_sha256=hashlib.sha256(parts['init']).hexdigest(), kernel_build_kind='qualified exact-byte reuse')
    # Fresh metadata for the two rebuilt workspaces. Other workspace bindings
    # are carried with the unchanged actor bytes and source-equivalence receipt.
    for name, extra in [('main', []), ('pinctrl', ['--manifest-path', str(ROOT / 'dross/user/apple-pinctrl/Cargo.toml')])]:
        data = subprocess.check_output(['cargo', 'metadata', '--locked', '--offline', '--format-version', '1', *extra], cwd=ROOT / 'dross')
        (ev / ('metadata-' + name + '.json')).write_bytes(data)
        sdk = {}
        for package in json.loads(data)['packages']:
            if package['name'] in ('dross-abi', 'dross-rt'):
                relative = 'dross/abi/Cargo.toml' if package['name'] == 'dross-abi' else 'dross/user/rt/Cargo.toml'
                assert Path(package['manifest_path']).resolve() == ROOT / relative
                sdk[package['name']] = dict(id=package['id'], manifest_path=package['manifest_path'], sha256=sha(ROOT / relative))
        assert set(sdk) == {'dross-abi', 'dross-rt'}
        record['SDK'][name] = sdk
    packet = work / 'packet'
    packet.mkdir()
    shutil.copyfile(donor / 'kernel.Image', packet / 'kernel.Image')
    cohort = COHORT
    config = recipe.configuration(cohort, recipe.LOW_SOURCE.read_text())
    parts['init.conf'] = config.encode()
    parts['boot-epoch'] = str(int(time.time())).encode()  # Loader chosen clock overrides fallback.
    bundle = packet / (cohort + '.bundle')
    bundle.write_bytes(pack.encode(sorted(parts.items())))
    selected = {name: modules / name for name in names}
    for name in recipe.BASE_DATA:
        (modules / name).write_bytes(parts[name])
        selected[name] = modules / name
    (modules / 'init.conf').write_bytes(parts['init.conf'])
    selected['init.conf'] = modules / 'init.conf'
    members = recipe.readback(bundle, selected)
    record.update(passed=True, packet=str(packet))
    save()
    manifest = copy.deepcopy(old)
    manifest.update(source=head, AMW_source_id=source_id.hex(), native_ELFs={name: actor_info[name]['compact'] for name in names},
                    full_provenance=record, cohorts={cohort: dict(bundle=recipe.record(bundle), members=members,
                    config=config, config_sha256=hashlib.sha256(parts['init.conf']).hexdigest(),
                    normal_Image=HASHES['kernel.Image'], separate_boot=True, retained_park=True,
                    **recipe.diagnostic_contract(cohort))}, evidence={}, physical_acceptance='Unqualified; Root executes the selected fresh prefix')
    # Parent adds current CPU/reuse receipts before final byte admission.
    for key in ('CPU_qualification', 'retained_artifacts', 'source_union', 'capability_recipe', 'continuation_contract', 'retained_consumer'):
        manifest.pop(key, None)
    manifest['qualified_donor'] = dict(source=DONOR, files=HASHES, original_manifest=old)
    (packet / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    assert not subprocess.check_output(['git', 'status', '--porcelain'])
    print(packet)


if __name__ == '__main__':
    main()
