#!/usr/bin/env python3
"""Check actual fixed cold diagnostic packet bytes; no execution or hardware."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import sys
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def digest(data):
    return hashlib.sha256(data).hexdigest()


def members(data):
    if data[:8] != b'DROSSRV1' or len(data) < 16:
        raise ValueError('bundle magic')
    count = struct.unpack_from('<Q', data, 8)[0]
    if count != 17 or 16 + 80 * count > len(data):
        raise ValueError('exact17members')
    result, spans = {}, []
    for i in range(count):
        row = data[16 + 80 * i:96 + 80 * i]
        name = row[:64].split(b'\0', 1)[0].decode()
        off, size = struct.unpack_from('<QQ', row, 64)
        if name in result or off % 4096 or off < 16 + 80 * count or off + size > len(data):
            raise ValueError('member identity/range')
        if any(off + size > start and off < end for start, end in spans):
            raise ValueError('member overlap')
        spans.append((off, off + size))
        result[name] = data[off:off + size]
    return result


def check(image, bundle, manifest, *, verify_sources=True):
    recipe = load('cold_recipe_check', HERE / 'prepare-native-driver-cohorts.py')
    elf = load('cold_native_check', HERE / 'native_elf.py')
    cohorts = set(manifest['cohorts'])
    if len(cohorts) != 1 or not cohorts <= {'wifi-deny-progress', 'wifi-topology-progress', 'wifi-passive1-progress'}:
        raise ValueError('one fixed diagnostic cohort')
    mode = next(iter(cohorts))
    if (manifest['kernel_mode'] != 'normal' or manifest['kernel_features'] != []
            or manifest['runtime_seconds'] != 0 or manifest['external_watchdog_seconds'] != 60
            or manifest['camera'] or not manifest['rootfs_read_only']
            or manifest['root_uuid'] != recipe.UUID or manifest['partition'] != 2
            or set(manifest['cohorts']) != {mode}):
        raise ValueError('normal restricted cohort')
    cohort = manifest['cohorts'][mode]
    for name, value in recipe.diagnostic_contract(mode).items():
        if cohort.get(name) != value:
            raise ValueError('diagnostic prefix ' + name)
    if digest(image) != manifest['Image']['sha256'] or len(image) != manifest['Image']['bytes']:
        raise ValueError('Image binding')
    if image[56:60] != b'ARM\x64' or b'DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1' not in image:
        raise ValueError('normal Image identity')
    if any(marker in image for marker in (
            b'DROSS_COLD_PROGRESS_CPU_FIXTURE_V1', b'DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1',
            b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED')):
        raise ValueError('CPU or private qualification Image')
    if digest(bundle) != cohort['bundle']['sha256'] or len(bundle) != cohort['bundle']['bytes']:
        raise ValueError('bundle binding')
    parts = members(bundle)
    expected = set(recipe.modules_for((mode,))) | set(recipe.BASE_DATA) | {'init.conf', 'boot-epoch'}
    if set(parts) != expected or set(cohort['members']) != expected:
        raise ValueError('selected members')
    for name, payload in parts.items():
        if cohort['members'][name] != {'bytes': len(payload), 'sha256': digest(payload)}:
            raise ValueError('member binding ' + name)
    config = parts['init.conf'].decode()
    recipe.validate(mode, config)
    if config != cohort['config'] or digest(parts['init.conf']) != cohort['config_sha256']:
        raise ValueError('configuration binding')
    for name, wanted in recipe.BASE_DATA.items():
        if digest(parts[name]) != wanted:
            raise ValueError('base data ' + name)
    if not parts['boot-epoch'].isdigit() or int(parts['boot-epoch']) <= 0:
        raise ValueError('boot epoch')
    for name in recipe.modules_for((mode,)):
        if elf.inspect(parts[name]) != manifest['native_ELFs'][name]:
            raise ValueError('native ELF ' + name)
    source_id = bytes.fromhex(manifest['source']) + b'AMW1' + bytes(8)
    if manifest['AMW_source_id'] != source_id.hex() or source_id not in parts['apple-pmgr']:
        raise ValueError('PMGR source marker')
    if image.count(parts['init']) != 1:
        raise ValueError('true init not embedded exactly once')
    build = manifest['full_provenance']
    if (build['source'] != manifest['source'] or not build['passed']
            or build['normal_Image_sha256'] != digest(image)
            or build['embedded_init_sha256'] != digest(parts['init'])
            or json.loads(build['kernel_fingerprint']['features']) != []
            or len(build['pinned_Fuchsia']) != 14):
        raise ValueError('build/source binding')
    for name in recipe.modules_for((mode,)):
        if build['actors'][name]['compact'] != manifest['native_ELFs'][name]:
            raise ValueError('compiled actor binding ' + name)
    for group in build['SDK'].values():
        if set(group) != {'dross-abi', 'dross-rt'}:
            raise ValueError('SDK package set')
        for name, relative in [('dross-abi', 'dross/abi/Cargo.toml'),
                               ('dross-rt', 'dross/user/rt/Cargo.toml')]:
            expected = str(Path(build['cwd']) / relative)
            if (group[name]['manifest_path'] != expected
                    or group[name]['sha256'] != build['sources'][relative]):
                raise ValueError('same-source SDK ' + name)
    if verify_sources:
        batch = subprocess.Popen(['git', 'cat-file', '--batch'], cwd=ROOT,
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        try:
            for path, wanted in build['sources'].items():
                batch.stdin.write((manifest['source'] + ':' + path + '\n').encode())
                batch.stdin.flush()
                row = batch.stdout.readline().split()
                if len(row) != 3 or row[1] != b'blob':
                    raise ValueError('missing frozen Git source ' + path)
                data = batch.stdout.read(int(row[2]))
                if batch.stdout.read(1) != b'\n' or digest(data) != wanted:
                    raise ValueError('frozen Git source ' + path)
        finally:
            batch.stdin.close()
            batch.stdout.close()
            if batch.wait() != 0:
                raise ValueError('Git source batch failed')
        for evidence in manifest['evidence'].values():
            path = Path(evidence['path'])
            if path.stat().st_size != evidence['bytes'] or digest(path.read_bytes()) != evidence['sha256']:
                raise ValueError('evidence binding ' + str(path))
    return dict(source=manifest['source'], members=len(parts), native_ELFs=len(recipe.modules_for((mode,))),
                source_hashes=len(build['sources']), prefix=recipe.diagnostic_contract(mode)['cold_syscall_prefix'], passed=True,
                physical_acceptance=False)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('packet', type=Path)
    a = p.parse_args()
    manifest = json.loads((a.packet / 'manifest.json').read_text())
    cohort = next(iter(manifest['cohorts']))
    print(json.dumps(check((a.packet / 'kernel.Image').read_bytes(),
                           (a.packet / (cohort + '.bundle')).read_bytes(), manifest), indent=2))


if __name__ == '__main__':
    main()
