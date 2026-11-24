#!/usr/bin/env python3
"""Build the pinned LibJS syntax parser against native Dross std and VM APIs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', type=Path, help='Authenticated Ladybird source from prepare.py')
    parser.add_argument('--archive', type=Path, help='Cached pinned source archive')
    parser.add_argument('--arch', choices=['x86_64', 'aarch64'], default='x86_64')
    parser.add_argument('--out', type=Path, required=True, help='Evidence directory')
    args = parser.parse_args()
    import prepare
    source = prepare.prepare(out=args.source, archive=args.archive)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    work = HERE / 'target/parser-source'
    work.mkdir(parents=True, exist_ok=True)
    hashes = {}
    for directory in ['AK/Rust', 'Libraries/LibJS/Parser/Rust', 'Libraries/LibUnicode/Rust', 'Libraries/RustAllocator']:
        src = source / directory
        shutil.copytree(src, work / directory, dirs_exist_ok=True)
        for file in sorted(src.rglob('*')):
            if file.is_file():
                hashes[str(file.relative_to(source))] = hashlib.sha256(file.read_bytes()).hexdigest()
    for name in ['Libraries/RustPanic.rs', 'Libraries/RustDemangle.rs']:
        shutil.copy2(source / name, work / name)
        hashes[name] = hashlib.sha256((source / name).read_bytes()).hexdigest()
    manifest = (source / 'Cargo.toml').read_text()
    shutil.copy2(HERE / 'parser-probe/Cargo.lock', work / 'Cargo.lock')
    lints = manifest[manifest.index('[workspace.lints.rust]'):]
    (work / 'Cargo.toml').write_text('''[workspace]
members = ["AK/Rust", "Libraries/LibJS/Parser/Rust", "Libraries/LibUnicode/Rust", "Libraries/RustAllocator", "probe"]
resolver = "2"
[profile.release]
panic = "abort"
''' + lints)
    region = work / 'AK/Rust/src/region.rs'
    region.write_text(region.read_text() + '\n' + (HERE / 'runtime/ak-region.rs').read_text())
    stack = work / 'AK/Rust/src/stack.rs'
    original = stack.read_text()
    selector = '#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]'
    assert original.count(selector) == 1
    stack.write_text(original.replace(selector, '#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "dross", windows)))]') + '\n' + (HERE / 'runtime/ak-stack.rs').read_text())
    probe = work / 'probe'
    shutil.copytree(HERE / 'parser-probe', probe, dirs_exist_ok=True)
    # Reuse exactly the upstream version of ICU properties for the native FFI.
    (probe / 'Cargo.toml').write_text(f'''[package]
name = "ladybird-parser-probe"
version = "0.1.0"
edition = "2024"
[dependencies]
ak = {{ path = "../AK/Rust" }}
libjs_parser = {{ path = "../Libraries/LibJS/Parser/Rust" }}
icu_properties = "=2.2.0"
dross-host = {{ path = {json.dumps(str(DROSS / 'toolchain/host'))} }}
dross-c-runtime = {{ path = {json.dumps(str(DROSS / 'toolchain/c-runtime'))} }}
''')
    command = [sys.executable, str(DROSS / 'toolchain/build.py'), '--locked', '--arch', args.arch, str(probe / 'Cargo.toml')]
    env = dict(os.environ, LADYBIRD_LINKS_AK='1')
    record = {'command': command, 'upstream_files': hashes,
              'upstream': prepare.PIN,
              'arch': args.arch,
              'build_script_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              'prepare_script_sha256': hashlib.sha256((HERE/'prepare.py').read_bytes()).hexdigest(),
              'cargo_lock_sha256': hashlib.sha256((work / 'Cargo.lock').read_bytes()).hexdigest(),
              'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=HERE, text=True).strip(),
              'configuration': 'LibJS parser only; no evaluator, regex validator, JIT or browser',
              'adapter_files': {str(p.relative_to(HERE)): hashlib.sha256(p.read_bytes()).hexdigest()
                                for folder in ['runtime', 'parser-probe'] for p in sorted((HERE/folder).rglob('*')) if p.is_file()}}
    with (out / 'build.log').open('w') as log:
        result = subprocess.run(command, cwd=DROSS, env=env, stdout=log, stderr=subprocess.STDOUT)
    record['returncode'] = result.returncode
    if result.returncode == 0:
        image = DROSS / f'toolchain/target/build/{args.arch}-unknown-dross/release/ladybird-parser-probe'
        record['image'] = str(image)
        record['image_sha256'] = hashlib.sha256(image.read_bytes()).hexdigest()
    (out / 'build.json').write_text(json.dumps(record, indent=2) + '\n')
    print((out / 'build.log').read_text()[-10000:])
    return result.returncode

if __name__ == '__main__':
    raise SystemExit(main())
