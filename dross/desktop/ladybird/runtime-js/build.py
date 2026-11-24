#!/usr/bin/env python3
"""Build native LibGC or the embedded LibJS runtime, retaining exact build evidence."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
sys.dont_write_bytecode = True
import prepare

HERE = Path(__file__).resolve().parent
SDK = HERE.parents[2]/'toolchain'

def source_hashes(source):
    hashes = {}
    for path in sorted(source.rglob('*')):
        if path.is_file() and '__pycache__' not in path.parts:
            with path.open('rb') as stream:
                hashes[str(path.relative_to(source))] = hashlib.file_digest(stream, 'sha256').hexdigest()
    return hashes

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
    parser.add_argument('--package', choices=['session-probe', 'download-probe', 'media-probe', 'media-services', 'gc', 'js', 'ipc', 'unicode', 'textcodec', 'image-decoders', 'image-decoder-service', 'image-service-probe', 'compositor', 'compositor-service', 'compositor-probe', 'embedding-headers', 'evaluator', 'gc-probe', 'ipc-probe', 'ipc-cpp-probe', 'image-probe', 'network-probe', 'request-service', 'request-probe', 'webrtc-service', 'webrtc-probe', 'wasm-probe', 'platform-probe'], default='js')
    parser.add_argument('--prepared', action='store_true', help='Reuse this task\'s prepared native source')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    source = prepare.WORK/'source' if args.prepared else prepare.prepare()
    if args.prepared:
        prepare.verify_upstream()
    spec = importlib.util.spec_from_file_location('native_sdk_prepare', SDK/'prepare.py')
    sdk = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(sdk)
    library = sdk.prepare()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    used_source = source_hashes(source)
    (out/'prepared-source.sha256.json').write_text(json.dumps(used_source, indent=2)+'\n')
    target = prepare.WORK/'cargo'
    flags = f'-C link-arg=-T{SDK.parent}/user/user.ld '+sdk.overlay_rustflags()+' --cfg=getrandom_backend="custom"'
    package = {'session-probe': 'ladybird-session-probe', 'download-probe': 'ladybird-download-probe', 'media-probe': 'ladybird-media-probe', 'media-services': 'ladybird-media-services', 'gc': 'libgc_rust', 'js': 'libjs_rust', 'ipc': 'libipc_rust', 'unicode': 'libunicode_rust', 'textcodec': 'libtextcodec_rust', 'image-decoders': 'libimagedecoders_rust', 'image-decoder-service': 'oscar-ladybird-image-decoder', 'image-service-probe': 'ladybird-image-service-probe', 'compositor': 'compositor_core', 'compositor-service': 'oscar-ladybird-compositor', 'compositor-probe': 'ladybird-compositor-probe', 'embedding-headers': 'libjs_embedding_headers', 'evaluator': 'ladybird-js-evaluator', 'gc-probe': 'ladybird-gc-probe', 'ipc-probe': 'ladybird-ipc-probe', 'ipc-cpp-probe': 'ladybird-ipc-cpp-probe', 'image-probe': 'ladybird-image-probe', 'network-probe': 'ladybird-network-probe', 'request-service': 'oscar-ladybird-request-server', 'webrtc-service': 'oscar-ladybird-web-rtc', 'webrtc-probe': 'ladybird-webrtc-probe', 'request-probe': 'ladybird-request-probe', 'wasm-probe': 'ladybird-wasm-probe', 'platform-probe': 'ladybird-platform-probe'}[args.package]
    manifests = {'webrtc-probe': HERE.parent/'network/webrtc/probe/Cargo.toml', 'media-probe': HERE.parent/'media-services/probe/Cargo.toml', 'media-services': HERE.parent/'media-services/service/Cargo.toml', 'webrtc-service': HERE.parent/'network/webrtc/service/Cargo.toml', 'request-service': HERE.parent/'network/requestserver/service/Cargo.toml', 'request-probe': HERE.parent/'network/requestserver/probe/Cargo.toml', 'image-service-probe': HERE.parent/'image-decoder/probe/Cargo.toml', 'image-decoder-service': HERE.parent/'image-decoder/service/Cargo.toml', 'compositor-probe': HERE.parent/'compositor/probe/Cargo.toml', 'network-probe': HERE.parent/'network/probe/Cargo.toml', 'compositor-service': HERE.parent/'compositor/service/Cargo.toml', 'gc-probe': HERE.parent/'gc/probe/Cargo.toml', 'ipc-cpp-probe': HERE.parent/'gc/ipc/probe/Cargo.toml', 'image-probe': HERE.parent/'gc/clients/image-probe/Cargo.toml'}
    manifests['session-probe'] = HERE.parent/'session/probe/Cargo.toml'
    manifests['download-probe'] = HERE.parent/'downloads/probe/Cargo.toml'
    manifest = HERE/f'{args.package}/Cargo.toml' if args.package in ['platform-probe', 'ipc-probe', 'wasm-probe', 'evaluator'] else manifests.get(args.package, source/'Cargo.toml')
    if manifest != source/'Cargo.toml' and not (manifest.parent/'Cargo.lock').exists():
        shutil.copy2(source/'Cargo.lock', manifest.parent/'Cargo.lock')
        # Add only the new executable's local dependency node while retaining
        # already pinned registry versions; all subsequent builds are locked.
        with (out/'lock-initialization.log').open('w') as log:
            subprocess.run(['cargo', 'metadata', '--offline', '--format-version', '1',
                            '--manifest-path', str(manifest)], stdout=subprocess.DEVNULL,
                           stderr=log, check=True)
    command = ['cargo', 'build', '--locked', '--release', '--manifest-path', str(manifest),
               '-p', package, '--no-default-features', '--target', str(SDK/f'target/{args.arch}-unknown-dross.json'),
               '-Zjson-target-spec', '-Zbuild-std=std,panic_abort', '-Zbuild-std-features=compiler-builtins-mem', '--message-format=json']
    if args.package == 'js' and args.arch != 'riscv64':
        command += ['--features', 'libjs_rust/jit']
    env = dict(os.environ, RUSTC_BOOTSTRAP='1', __CARGO_TESTS_ONLY_SRC_ROOT=str(library),
               CARGO_TARGET_DIR=str(target), RUSTFLAGS=flags, LADYBIRD_LINKS_AK='1',
               CC=str(SDK/'mesa/compiler.py'), CXX=str(SDK/'mesa/compiler.py')+' --cxx',
               AR=str(SDK/'c-runtime/ar'), CFLAGS=f'--dross-arch={args.arch}', CXXFLAGS=f'--dross-arch={args.arch}')
    if args.package == 'session-probe':
        env['LIBWEB_RUST_BINDINGS'] = str(HERE.parent/'target/web'/args.arch/'source/LibWeb/Bindings/RustBindings.rs')
    pin = json.loads((HERE.parent/'upstream.json').read_text())
    if args.package in ['webrtc-service', 'webrtc-probe']:
        env['CFLAGS'] += ' -D_GNU_SOURCE'
    record = {'command': command, 'RUSTFLAGS': flags, 'upstream': pin, 'arch': args.arch,
              'source': {'upstream_authenticated': True, 'prepared_files': 'prepared-source.sha256.json',
                         'prepared_manifest_sha256': hashlib.sha256((out/'prepared-source.sha256.json').read_bytes()).hexdigest()},
              'configuration': {'js': 'complete embedded runtime; JIT on x86/ARM, portable interpreter on RV64; standalone CLI utilities excluded', 'gc': 'native LibGC Rust collector', 'ipc': 'native capability transport', 'gc-probe': 'real native GC integration', 'platform-probe': 'native platform adapter acceptance'}.get(args.package, package),
              'overlays': {str(p.relative_to(HERE)): hashlib.sha256(p.read_bytes()).hexdigest() for p in HERE.rglob('*') if p.is_file() and '__pycache__' not in p.parts},
              'artifacts': [], 'build_scripts': []}
    if manifest != source/'Cargo.toml':
        record['package_source_sha256'] = {
            str(path.relative_to(manifest.parent)): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(manifest.parent.rglob('*'))
            if path.is_file() and 'target' not in path.relative_to(manifest.parent).parts
            and '__pycache__' not in path.parts
        }
    if manifest != source/'Cargo.toml':
        record['local_source_files'] = source_hashes(manifest.parent)
    if args.package in ['webrtc-service', 'webrtc-probe']:
        dependency_root = HERE.parent/'target/webrtc-deps'
        dependencies = json.loads((dependency_root/'sources.json').read_text())
        for dependency in dependencies.values():
            dependency['files'] = source_hashes(Path(dependency['path']))
        (out/'native-async-dependencies.json').write_text(json.dumps(dependencies, indent=2)+'\n')
        record['native_async_dependencies_sha256'] = hashlib.sha256((out/'native-async-dependencies.json').read_bytes()).hexdigest()
        record['webrtc_overlays'] = source_hashes(HERE.parent/'network/webrtc')
    with (out/'build.log').open('w') as log:
        process = subprocess.Popen(command, cwd=SDK.parent, env=env, stdout=subprocess.PIPE, stderr=log, text=True)
        for line in process.stdout:
            message = json.loads(line)
            if message.get('reason') == 'compiler-message':
                log.write(message['message'].get('rendered', ''))
            elif message.get('reason') == 'compiler-artifact':
                record['artifacts'].append({key: message[key] for key in ['package_id', 'target', 'filenames']})
            elif message.get('reason') == 'build-script-executed':
                record['build_scripts'].append({key: message[key] for key in ['package_id', 'out_dir']})
        record['returncode'] = process.wait()
    lock_path = manifest.parent/'Cargo.lock'
    record['cargo_lock_sha256'] = hashlib.sha256(lock_path.read_bytes()).hexdigest() if lock_path.exists() else None
    if lock_path.exists():
        shutil.copy2(lock_path, out/'Cargo.lock')
    final_source = source_hashes(source)
    record['source']['files_changed_during_build'] = sorted(name for name in used_source.keys() | final_source.keys() if used_source.get(name) != final_source.get(name))
    (out/'build.json').write_text(json.dumps(record, indent=2)+'\n')
    print((out/'build.log').read_text()[-10000:])
    if record['returncode'] == 0:
        if args.package == 'media-services':
            for entry in record['artifacts']:
                if entry['target']['name'].startswith('oscar-ladybird-') and 'bin' in entry['target']['kind']:
                    for filename in entry['filenames']:
                        print(filename)
        else:
            print(target/f'{args.arch}-unknown-dross/release'/(package if args.package.endswith(('probe', '-service')) or args.package == 'evaluator' else f'lib{package}.a'))
        for entry in record['build_scripts']:
            header = Path(entry['out_dir'])/'RustFFI.h'
            if package in entry['package_id'] and header.exists():
                print(header)
    return record['returncode']

if __name__ == '__main__':
    raise SystemExit(main())
