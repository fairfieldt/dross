#!/usr/bin/env python3
"""Pack the full J413 desktop plus qualified native GPU checks; no hardware access."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[3]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def power_cutoff_additions(values):
    """Admit only the recorded additive cutoff ABI change for cached power ELFs."""
    parent = '11e9ce7100118569063a56158edf5c57c29c6199'
    pins = {
        'dross/abi/src/lib.rs': (
            '389af7a92fb141f6ff9af97841bdaa3e4a3b7b740070c66bd09a53c45fbb98ba',
            '06a2495e52e810849724b4c9be4601e06fc9bc940cbb6286f5771046b89f7bd1'),
        'dross/user/rt/src/sys.rs': (
            '84882d5d7bfe97eb2a758015526f854cd0598868de5900d9251dccf4f803277c',
            '75fce1bf90d46a7666177ad8075ce545426c97b188330c397ebe6960c12de983'),
    }
    delta = {}
    for name, (old_hash, new_hash) in pins.items():
        current = (ROOT / name).read_bytes()
        if hashlib.sha256(current).hexdigest() == values[name]:
            continue
        old = subprocess.check_output(['git', 'show', parent + ':' + name], cwd=ROOT)
        assert hashlib.sha256(old).hexdigest() == values[name] == old_hash, name
        assert hashlib.sha256(current).hexdigest() == new_hash, name
        if name == 'dross/abi/src/lib.rs':
            expected = old.replace(b'pub mod io;\n', b'pub mod io;\npub mod audio_cutoff;\n')
            expected = expected.replace(
                b'pub mod sys {\n',
                b'pub mod sys {\n    /// Fixed typed AP88 cutoff/low-check operations; see audio_cutoff.\n'
                b'    pub const AUDIO_CUTOFF:u64=117;\n')
            assert current == expected, name
        else:
            assert current.startswith(old), name
        delta[name] = {'qualified': old_hash, 'current': new_hash}
    return {'parent': parent, 'delta': delta,
            'scope': 'Cached power ELFs remain the original binaries. Existing ABI declarations and '
                     'RT syscall bodies are byte-identical; only module/opcode117 and appended '
                     'cutoff wrappers were added. No relink or new hardware compatibility claim.'}


def elf(data):
    assert data[:6] == b'\x7fELF\x02\x01' and len(data) >= 64
    kind, machine = struct.unpack_from('<HH', data, 16)
    assert (kind, machine) == (2, 183), (kind, machine)
    entry, phoff = struct.unpack_from('<QQ', data, 24)
    width, count = struct.unpack_from('<HH', data, 54)
    assert width == 56 and 0 < count and phoff + width * count <= len(data)
    headers = [struct.unpack_from('<IIQQQQQQ', data, phoff + i * width) for i in range(count)]
    assert not any(p[0] in [2, 3] or p[0] == 1 and p[1] & 3 == 3 for p in headers)
    assert any(p[0] == 1 and p[1] & 1 and p[3] <= entry < p[3] + p[6] for p in headers)
    return {'type': kind, 'machine': machine, 'entry': entry, 'no_interp_or_dynamic': True,
            'no_writable_executable_load': True, 'program_headers': headers}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['work', 'out', 'evidence-root', 'kernel-handoff', 'radio-adoption', 'owner-build']:
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--power-lid-handoff', type=Path)
    args = parser.parse_args()
    work, out, evidence = args.work.resolve(), args.out.resolve(), args.evidence_root.resolve()
    if not work.is_relative_to(ROOT / 'target') or work.exists():
        parser.error('--work must be a NEW directory under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a NEW persistent results directory')
    if 'results' not in evidence.parts or 'target' in evidence.parts:
        parser.error('--evidence-root must be persistent primary results')
    records = {}

    def record(path):
        path = path.resolve()
        records[str(path)] = sha(path)
        return json.loads(path.read_text())

    def qualified(item, fallback=None):
        path = Path(item.get('path', fallback)).resolve()
        assert path.is_relative_to(ROOT), path
        assert sha(path) == item['sha256'], path
        if 'bytes' in item:
            assert path.stat().st_size == item['bytes'], path
        return path

    def source_check(values, allowed=()):
        delta = {}
        for name, expected in values.items():
            current = sha(ROOT / name)
            if current != expected:
                delta[name] = {'qualified': expected, 'current': current}
        assert set(delta) <= set(allowed), delta
        return delta

    kernel = record(args.kernel_handoff)
    radio = record(args.radio_adoption)
    assert kernel['passed'] and not kernel['source_changes_after_build'] and not kernel['source_changes_after_smoke']
    assert radio['all_qualified_sources_match'] and radio['independent_review']
    source_check(kernel['sources_before'])
    collection = record(evidence / 'platform-collection/handoff.json')
    source_check(collection['tested_production'])
    owner = record(args.owner_build)
    assert owner['returncode'] == 0 and not owner['changed_sources']
    owner_delta = source_check(owner['sources'], ['dross/Cargo.lock'])
    native = record(evidence / 'native-agx-files/handoff-v1.json')
    carrier = record(evidence / 'native-agx-files/carrier-handoff-v1.json')
    launch = record(evidence / 'native-agx-launch/handoff-identities.json')
    source_check(native['source_paths'])
    source_check(launch['paths'])
    files = record(evidence / 'agx-files-native-build-3/files-manifest.json')
    source_check(files['client_frozen_sources'])
    coherent = Path(native['coherent_record'])
    assert sha(coherent) == native['coherent_record_sha256'] == carrier['coherent_record_sha256']
    records[str(coherent)] = sha(coherent)
    # The cached GPU owner predates unrelated platform packages. Prove none of
    # its existing locked dependency records changed; do not relink old archives.
    old_lock = tomllib.loads(subprocess.check_output(['git', 'show', owner['source'] + ':dross/Cargo.lock'], cwd=ROOT, text=True))
    new_lock = tomllib.loads((ROOT / 'dross/Cargo.lock').read_text())
    key = lambda p: (p['name'], p['version'], p.get('source'))
    old_packages = {key(p): p for p in old_lock['package']}
    new_packages = {key(p): p for p in new_lock['package']}
    lock_changes = [k for k, value in old_packages.items() if new_packages.get(k) != value]
    assert {k[0] for k in lock_changes} <= {'apple-smc', 'pcid'}, lock_changes
    pending = [key(p) for p in old_lock['package'] if p['name'] == 'apple-agxd']
    assert len(pending) == 1
    owner_dependencies = set()
    while pending:
        selected = pending.pop()
        if selected in owner_dependencies:
            continue
        owner_dependencies.add(selected)
        package = old_packages[selected]
        assert new_packages.get(selected) == package, selected
        for dependency in package.get('dependencies', []):
            words = dependency.split()
            candidates = [k for k in old_packages if k[0] == words[0]
                          and (len(words) < 2 or k[1] == words[1])]
            assert len(candidates) == 1, dependency
            pending.append(candidates[0])
    base = ROOT / 'dross/target/apple-m2-desktop'
    baseline = record(base / 'manifest.json')
    modules = {}
    for name, item in baseline['modules'].items():
        if name == 'init.conf':
            continue
        path = base / 'modules' / name
        if name == 'tpmtfw-j413.bin':
            path = ROOT / 'target/apple-m2/fw-validated/tpmtfw-j413.bin'
        assert sha(path) == item['sha256'], name
        modules[name] = path
    original_conf = base / 'init.conf'
    assert sha(original_conf) == baseline['modules']['init.conf']['sha256']
    modules['init'] = qualified(kernel['artifacts']['init'])
    modules['apple-smc'] = qualified(radio['modules']['apple-smc'])
    power = record(args.power_lid_handoff) if args.power_lid_handoff else None
    power_sources = {}
    power_compatibility = None
    if power:
        assert power['passed']
        power_sources = {**power['reference_sources'], **power['owned_sources']}
        power_compatibility = power_cutoff_additions(power_sources)
        source_check(power_sources, power_compatibility['delta'])
        for name in ['apple-smc', 'powerd', 'power-lidcheck', 'serviced']:
            modules[name] = qualified(power['artifacts'][name])
            elf(modules[name].read_bytes())
    image = qualified(kernel['artifacts']['kernel.Image'])
    gpu_target = ROOT / 'target/apple-m2/gpu-native-cargo/aarch64-unknown-none/release'
    desktop = record(evidence / 'agx-desktop-native-build-2/desktop-manifest.json')
    raw = {
        name: qualified(owner['binaries'][name], gpu_target / name)
        for name in ['apple-agxd', 'apple-agx-run']
    }
    raw['apple-mtp'] = qualified(desktop['raw_inputs']['apple-mtp'])
    raw['oscar-launcher'] = qualified(launch['artifacts']['oscar-launcher'])
    for name in ['oscar-wgpu-agxcopycheck', 'oscar-wgpucheck', 'oscar-wgpu-agxfilecheck', 'oscar-wgpudraw']:
        raw[name] = qualified(native['artifacts'][name])
    for name in ['dross-gl-hardware-check', 'dross-surfman-hardware-check', 'dross-surfman-check']:
        raw[name] = qualified(carrier['artifacts'][name])
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from module import compact
    from pack import pack
    work.mkdir(parents=True)
    temporary = work / 'modules'
    temporary.mkdir()
    raw_inputs = {}
    for name, path in raw.items():
        data = path.read_bytes()
        original_elf = elf(data)
        packed = compact(data)
        dst = temporary / name
        dst.write_bytes(packed)
        assert elf(packed)['program_headers'] == original_elf['program_headers']
        raw_inputs[name] = {'path': str(path), 'sha256': sha(path), 'bytes': len(data),
                            'packed_sha256': sha(dst), 'packed_bytes': len(packed), 'elf': original_elf}
        modules[name] = dst
    spec = importlib.util.spec_from_file_location('app_catalog', ROOT / 'dross/desktop/tools/app_catalog.py')
    catalog = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(catalog)
    # The uncorrected cached native Quake is deliberately absent. Keep all11
    # baseline entries and add the already-qualified native wgpudraw entry.
    apps = '\n'.join(line for line in catalog.catalog('aarch64', native_gpu=True).decode().splitlines()
                     if not line.startswith('quake-wgpu ')) + '\n'
    rows = catalog.entries(apps.encode())
    assert len(rows) == 12 and {row[1] for row in rows} <= set(modules)
    (work / 'apps.conf').write_text(apps)
    modules['apps.conf'] = work / 'apps.conf'
    lines = ['channel agx']
    if power:
        lines.extend(['channel smcpower', 'channel smclid', 'channel powerready',
                      'channel power-admin', 'channel power-reader'])
    for line in original_conf.read_text().splitlines():
        line = line.replace(' %writable=1', '')
        if line.startswith('require sessiondone ') or line == 'reboot':
            continue
        if power and line.startswith('broker '):
            line += ' @power-admin=admin/power @power-reader=view/power-status %rules/power-status=power:power'
        if power and line.startswith('native apple-smc '):
            line += ' @smcpower=power @smclid=lid %chip=$apple-smc-chip %board=$apple-smc-board'
        if line.startswith('native oscar-session '):
            lines.extend([
                'native-check oscar-wgpu-agxcopycheck 0',
                'native-check dross-surfman-check 0',
                'native apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve',
                'native-check apple-agx-run 0 @+agx=factory @module/oscar-wgpucheck=image %child=oscar-wgpucheck %timeout-ms=45000',
                'native-check apple-agx-run 0 @+agx=factory @module/dross-gl-hardware-check=image %child=dross-gl-hardware-check %timeout-ms=45000',
                'native-check apple-agx-run 0 @+agx=factory @module/dross-surfman-hardware-check=image %child=dross-surfman-hardware-check %timeout-ms=45000',
            ])
        if line.startswith('native oscar-launcher '):
            line = line.replace('%start=terminal,notepad', '%start=terminal,notepad,wgpudraw')
            line += ' @+agx=gpu @module/apps.conf=apps @module/oscar-wgpudraw=module/oscar-wgpudraw %gpu-hardware=1 %gpu-backend=vulkan'
        if line.startswith('check /bin/busybox '):
            lines.append('native-check apple-agx-run 0 @+agx=factory @module/oscar-wgpu-agxfilecheck=image %child=oscar-wgpu-agxfilecheck %timeout-ms=120000')
        lines.append(line)
        if power and line == 'check /usr/bin/kmsg 0 /tmp/boot.log':
            lines.extend([
                'native powerd @smcpower=smc @smclid=lid @power-admin=services/broker-admin @powerready=ready',
                'require powerready 5000 7265616479',
                'native-check power-lidcheck 0 @power-reader=services',
            ])
    conf = '\n'.join(lines) + '\nsleep 604800000\n'
    assert conf.count('native apple-agxd ') == 1 and conf.count('native apple-smc ') == 1
    assert conf.count('native-check apple-agx-run ') == 4 and '%writable=1' not in conf
    assert 'require sessiondone' not in conf and '\nreboot\n' not in conf
    assert 'native oscar-session ' in conf and '%start=terminal,notepad,wgpudraw' in conf
    if power:
        assert conf.count('native powerd ') == 1 and conf.count('native-check power-lidcheck ') == 1
        assert conf.count('@smclid=lid') == 2 and conf.count('@smcpower=') == 2
    (work / 'init.conf').write_text(conf)
    modules['init.conf'] = work / 'init.conf'
    pack(work / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    shutil.copyfile(image, work / 'kernel.Image')
    module_inputs = {name: {'path': str(path), 'sha256': sha(path), 'bytes': path.stat().st_size} for name, path in modules.items()}
    with (work / 'desktop.bundle').open('rb') as stream:
        header = stream.read(4096)
        count = struct.unpack_from('<Q', header, 8)[0]
        names = []
        for i in range(count):
            at = 16 + i * 80
            name = header[at:at + 64].split(b'\0', 1)[0].decode()
            offset, length = struct.unpack_from('<QQ', header, at + 64)
            assert offset % 4096 == 0 and length > 0
            stream.seek(offset)
            data = stream.read(length)
            if name != 'boot-epoch':
                assert len(data) == module_inputs[name]['bytes']
                assert hashlib.sha256(data).hexdigest() == module_inputs[name]['sha256']
            names.append(name)
        assert count == 42 + (2 if power else 0)
        assert len(set(names)) == count and set(names) == set(modules) | {'boot-epoch'}
    # The temporary compact copies have been consumed by packing and readback.
    # Root can review each immutable packed member and the retained raw input.
    shutil.rmtree(temporary)
    source_check(kernel['sources_before'])
    source_check(native['source_paths'])
    source_check(launch['paths'])
    source_check(power_sources, power_compatibility['delta'] if power_compatibility else ())
    record_data = {
        'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'scope': 'Full J413 desktop/grouped boot regression, baseline11apps plus native3D; CPU permission/Surfman, GPU wgpu/GL/Surfman/File checks. No hardware executed by preparation.',
        'prepare_sha256': sha(Path(__file__)), 'qualification_records': records,
        'frozen_kernel_sources': kernel['sources_before'], 'frozen_client_sources': native['source_paths'],
        'frozen_launcher_sources': launch['paths'], 'owner_sources': owner['sources'],
        'frozen_power_sources': power_sources,
        'power_additive_cutoff_compatibility': power_compatibility,
        'owner_source_delta': owner_delta,
        'lock_delta': {'changed_existing': lock_changes,
                       'new_packages': [k for k in new_packages if k not in old_packages],
                       'unchanged_owner_dependency_closure': sorted(owner_dependencies),
                       'gpu_runtime_packages_unchanged': True},
        'raw_inputs': raw_inputs, 'module_inputs': module_inputs,
        'packed_names': names, 'packed_count': count, 'apps': rows, 'init_conf': conf,
        'startup_handle_accounting': {'outer': count, 'platform_inner': 26, 'expanded_local': count + 25,
                                      'old_flat_would_exceed_64': True,
                                      'scope': 'Predicted from kernel FDT module filtering and26 actual prior J413 platform grants; actual new boot must confirm expanded names.'},
        'files': {name: {'sha256': sha(work / name), 'bytes': (work / name).stat().st_size}
                  for name in ['kernel.Image', 'desktop.bundle', 'init.conf', 'apps.conf']},
        'retention': 'No sessiondone wait/reboot/whole-owner drain. Raw GPU, desktop and readonly filesystem remain resident until the bounded external watchdog resets.',
        'recommended_runtime_seconds': 120,
        'watchdog_scope': 'Existing apple-watchdog feeds for requested120s then45s grace; installed-m1n1 return normally follows60s watchdog expiry and enumeration. Root must observe recovery before release.',
        'hardware_access': False, 'kernel_builds': 0, 'sdk_builds': 0, 'native_relinks': 0,
        'actual_new_boot_or_gpu_claim': False,
        'cleanup': {'consumed_temporary_compacts_removed': True,
                    'retained_consumer': 'Root review and bounded native full-desktop/GPU regression',
                    'remaining_generated_files': [str(path) for path in work.iterdir() if path.is_file()]},
    }
    out.mkdir(parents=True)
    (out / 'pack.json').write_text(json.dumps(record_data, indent=2) + '\n')
    print(json.dumps({'work': str(work), 'packed_count': count, 'apps': len(rows),
                      'files': record_data['files'], 'hardware_access': False}, indent=2))


if __name__ == '__main__':
    main()
