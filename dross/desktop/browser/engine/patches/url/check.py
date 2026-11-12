#!/usr/bin/env python3
"""Check exact pinned url source and Dross helper semantics on a byte-native host."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tomllib

HERE = Path(__file__).resolve().parent
BROWSER = HERE.parents[2]
SHA = 'ff67a8a4397373c3ef660812acab3268222035010ab8680ec4215f38ba3d0eed'
PATCH = HERE / '10-dross-byte-paths.patch'

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def checked(command, log, *, env=None):
    with log.open('w') as output:
        subprocess.run(command, stdout=output, stderr=subprocess.STDOUT, check=True, env=env)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--archive', type=Path)
    args = parser.parse_args()
    if sys.platform == 'win32':
        parser.error('run on a byte-native host (Linux or macOS)')
    out = args.out.resolve()
    if 'target' in out.parts:
        parser.error('retain source/results outside target/')
    out.mkdir(parents=True, exist_ok=False)
    archive = args.archive
    if archive is None:
        cache = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')) / 'registry/cache'
        archives = [p for p in cache.glob('*/url-2.5.8.crate') if digest(p) == SHA]
        if len(archives) != 1:
            raise ValueError('provide the checksum-pinned url2.5.8 archive with --archive')
        archive = archives[0]
    if digest(archive) != SHA:
        raise ValueError('url archive does not match original Servo pin')
    original = tomllib.loads((BROWSER / 'engine/Cargo.lock').read_text())
    url = next(p for p in original['package'] if p['name'] == 'url')
    assert url['version'] == '2.5.8' and url['checksum'] == SHA
    with tarfile.open(archive) as package:
        package.extractall(out, filter='data')
    source = out / 'url-2.5.8'
    before = {str(p.relative_to(source)): digest(p) for p in source.rglob('*') if p.is_file()}
    checked(['patch', '--batch', '--fuzz=0', '--dry-run', '-p1', '-d', str(source), '-i', str(PATCH)], out / 'dry-apply.log')
    checked(['patch', '--batch', '--fuzz=0', '-p1', '-d', str(source), '-i', str(PATCH)], out / 'apply.log')
    changed = [name for name, sha in before.items() if digest(source / name) != sha]
    assert changed == ['src/lib.rs'], changed
    native = out / 'url-native-helper-test'
    shutil.copytree(source, native)
    lib = native / 'src/lib.rs'
    text = lib.read_text()
    guard = '#[cfg(all(feature = "std", target_os = "dross"))]\nmod dross_file_paths'
    assert text.count(guard) == 1
    text = text.replace(guard, '#[cfg(feature = "std")]\nmod dross_file_paths')
    first = 'path_to_file_url_segments(path.as_ref(), &mut serialization)?'
    second = 'return file_url_segments_to_pathbuf(estimated_capacity, host, segments);'
    assert text.count(first) == 1 and text.count(second) == 1
    text = text.replace(first, 'dross_file_paths::' + first)
    text = text.replace(second, 'return dross_file_paths::file_url_segments_to_pathbuf(estimated_capacity, host, segments);')
    lib.write_text(text)
    # Only this test copy selects the actual Dross helper bodies. No target/OS
    # cfg is changed; the public method/parser/origin bodies remain pinned.
    record = {'archive_sha256': SHA, 'patch_sha256': digest(PATCH), 'changed_upstream_files': changed,
              'rustc': subprocess.check_output(['rustc', '-Vv'], text=True),
              'test_selection': ['compile dross_file_paths module on host',
                                 'redirect two public conversion calls to exact helper bodies'],
              'cases': digest(HERE / 'semantics.rs'), 'stages': []}
    env = dict(os.environ, CARGO_TARGET_DIR=str(BROWSER / 'target/url-path-check'))
    pins = {(p['name'], p['version'], p.get('source'), p.get('checksum')) for p in original['package']}
    lock = None
    for name, dependency in [('host', source), ('dross-helpers', native)]:
        harness = out / (name + '-check')
        (harness / 'tests').mkdir(parents=True)
        (harness / 'Cargo.toml').write_text('[package]\nname="dross-url-path-check"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\nurl={path='+json.dumps(str(dependency))+'}\n')
        shutil.copy2(HERE / 'semantics.rs', harness / 'tests/semantics.rs')
        (harness / 'Cargo.lock').write_bytes(lock if lock else (BROWSER / 'engine/Cargo.lock').read_bytes())
        manifest = str(harness / 'Cargo.toml')
        if lock is None:
            checked(['cargo', 'metadata', '--offline', '--format-version', '1', '--manifest-path', manifest], out / 'resolve.log', env=env)
            lock = (harness / 'Cargo.lock').read_bytes()
        resolved = tomllib.loads((harness / 'Cargo.lock').read_text())
        external = [p for p in resolved['package'] if p.get('source')]
        for p in external:
            assert (p['name'], p['version'], p['source'], p.get('checksum')) in pins, p
        current = dict(env)
        current.pop('DROSS_URL_HELPERS', None)
        if name == 'dross-helpers':
            current['DROSS_URL_HELPERS'] = '1'
        command = ['cargo', 'test', '--offline', '--locked', '--manifest-path', manifest, '--test', 'semantics']
        record['stages'].append({'name': name, 'command': command, 'external_packages': len(external), 'lock_sha256': digest(harness / 'Cargo.lock')})
        (out / 'check.json').write_text(json.dumps(record, indent=2) + '\n')
        checked(command, out / (name + '.log'), env=current)
        assert (harness / 'Cargo.lock').read_bytes() == lock
    record['passed'] = True
    (out / 'check.json').write_text(json.dumps(record, indent=2) + '\n')
    print(out, 'PASS:9 host +9 exact Dross-helper semantic tests; external pins unchanged')

if __name__ == '__main__':
    main()
