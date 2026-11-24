#!/usr/bin/env python3
"""Build the pinned Ladybird browser and native Oscar helper processes."""
import argparse
import datetime
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
TARGET = HERE / 'target'


def primary_checkout():
    common = Path(subprocess.check_output(['git', 'rev-parse', '--git-common-dir'], cwd=REPO, text=True).strip())
    return (REPO / common).resolve().parent


def inputs():
    """Source and tool identity for repeated helper recipes in one ship batch."""
    paths = subprocess.check_output(['git', 'ls-files', '--cached', '--others', '--exclude-standard', '--',
                                    'dross', 'driver'], cwd=REPO, text=True).splitlines()
    sources = {name: hashlib.sha256((REPO / name).read_bytes()).hexdigest()
               for name in sorted(set(paths)) if (REPO / name).is_file()}
    tools = {command: subprocess.check_output(command.split(), cwd=REPO, text=True).strip()
             for command in ['rustc -Vv', 'zig version', 'cmake --version', 'ninja --version']}
    spec = importlib.util.spec_from_file_location('ladybird_toolchain_identity', HERE / 'dependencies.py')
    native = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(native)
    return {'sources': sources, 'tools': tools, 'native_toolchain': native.native_toolchain_identity()}


class Build:
    def __init__(self, arch, out, jobs, identity):
        self.arch, self.out, self.jobs = arch, out, jobs
        self.source = TARGET / 'upstream'
        self.gc = TARGET / {'x86_64': 'gc', 'aarch64': 'gc-arm', 'riscv64': 'gc-rv'}[arch]
        self.js = TARGET / {'x86_64': 'js-cpp', 'aarch64': 'js-cpp-arm', 'riscv64': 'js-cpp-rv'}[arch]
        suffix = '' if arch == 'x86_64' else '-' + arch
        self.ipc = TARGET / ('ipc-cpp' + suffix)
        self.clients = TARGET / ('clients' + suffix)
        self.media = TARGET / ('media' + suffix)
        self.images = TARGET / ('image-decoders' + suffix)
        self.web = TARGET / 'web' / arch
        self.deps = TARGET / 'native-deps' / arch / 'build.json'
        self.icu = TARGET / 'unicode' / arch / 'build.json'
        self.env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1', LADYBIRD_GC_BUILD=str(self.gc))
        self.rust_builds = []
        self.record = {'arch': arch, 'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
                       'upstream': json.loads((HERE / 'upstream.json').read_text()), 'inputs': identity, 'steps': []}

    def run(self, name, script, *args):
        command = list(map(str, [sys.executable, HERE / script, *args]))
        step = {'name': name, 'command': command, 'log': name + '.log'}
        self.record['steps'].append(step)
        self.save()
        print(f'Ladybird {self.arch}: {name}', flush=True)
        with (self.out / step['log']).open('w') as log:
            result = subprocess.run(command, cwd=REPO, env=self.env, stdout=log, stderr=subprocess.STDOUT)
        step['returncode'] = result.returncode
        self.save()
        if result.returncode:
            raise SystemExit(f'{name} failed; see {self.out / step["log"]}')

    def save(self):
        (self.out / 'build.json').write_text(json.dumps(self.record, indent=2) + '\n')

    def rust(self, package):
        out = self.out / ('rust-' + package)
        self.run('rust-' + package, 'runtime-js/build.py', '--arch', self.arch, '--prepared',
                 '--package', package, '--out', out)
        self.rust_builds.append(out / 'build.json')

    def header(self, crate, name='RustFFI.h'):
        build = (TARGET / f'runtime-js/cargo/{self.arch}-unknown-dross/release/build').resolve()
        paths = set()
        for manifest in self.rust_builds:
            record = json.loads(manifest.read_text())
            if record['arch'] != self.arch or record['returncode']:
                raise SystemExit(f'Unsuccessful or mismatched Rust build: {manifest}')
            for entry in record['build_scripts']:
                out = Path(entry['out_dir']).resolve()
                if out.is_relative_to(build) and out.parent.name.startswith(crate + '-'):
                    path = out / name
                    if path.is_file():
                        paths.add(path)
        paths = sorted(paths)
        if not paths or len({path.read_bytes() for path in paths}) != 1:
            raise SystemExit(f'Generated {crate}/{name} headers missing or inconsistent for {self.arch}')
        self.record.setdefault('generated_headers', {})[crate + '/' + name] = {
            'path': str(paths[0]), 'sha256': hashlib.sha256(paths[0].read_bytes()).hexdigest()}
        return paths[0]

    def compile(self):
        arch, jobs = ['--arch', self.arch], ['-j', self.jobs]
        self.run('graphics-provider', '../../toolchain/gl/provider.py', *arch, *jobs,
                 '--out', self.out / 'graphics-provider')
        self.env.update(json.loads((self.out / 'graphics-provider/build.json').read_text())['environment'])
        self.run('upstream', 'prepare.py')
        self.run('runtime-source', 'runtime-js/prepare.py')
        self.run('sqlite-source', 'application/prepare.py')
        self.run('renderer', 'renderer/build.py', *arch, *jobs)
        self.run('unicode', 'unicode/build.py', *arch, '--out', self.icu.parent, *jobs)
        self.run('dependencies', 'native-deps/build.py', *arch, *jobs)
        self.run('webgl', 'webgl/build.py', *arch, '--out', TARGET / 'webgl' / self.arch, *jobs)
        self.run('protocols', 'native-deps/protocols.py', *arch, '--out', TARGET / 'protocols' / self.arch,
                 '--native-deps-manifest', self.deps, *jobs)
        self.run('web-generators', 'web/generate.py', '--source', self.source, '--out', self.web)
        rust_web = self.out / 'rust-web'
        self.run('rust-web', 'web/build-rust.py', *arch, '--generated', self.web / 'source', '--out', rust_web)
        self.rust_builds.append(rust_web / 'build.json')
        for package in ['gc', 'embedding-headers', 'image-decoders', 'compositor']:
            self.rust(package)
        self.run('gc-core', 'gc/build.py', *arch, '--source', self.source, '--out', self.gc,
                 '--gc-header', self.header('libgc_rust'), *jobs)
        self.run('js-core', 'gc/js_build.py', *arch, '--source', self.source, '--out', self.js,
                 '--gc-build', self.gc, '--icu-manifest', self.icu, '--native-deps-manifest', self.deps,
                 '--unicode-header', self.header('libunicode_rust'), '--textcodec-header', self.header('libtextcodec_rust'),
                 '--url-header', self.header('liburl_rust'), '--regex-header', self.header('libregex_rust'),
                 '--xml-header', self.header('libxml_rust'),
                 '--embedding-headers', self.header('libjs_embedding_headers', 'LibJS/Embedding/ABI.h').parents[2], *jobs)
        self.run('ipc', 'gc/ipc/build.py', *arch, '--source', self.source, '--out', self.ipc,
                 '--gc-build', self.gc, '--js-build', self.js, *jobs)
        clients = [*arch, '--source', self.source, '--gc-build', self.gc, '--ipc-build', self.ipc,
                   '--js-build', self.js, '--web-build', self.web, '--deps-manifest', self.deps,
                   '--icu-manifest', self.icu, *jobs]
        self.run('clients', 'gc/clients/build.py', *clients, '--out', self.clients)
        self.run('media-libraries', 'gc/clients/build.py', *clients, '--out', self.media,
                 '--libraries', 'LibAudio', 'LibMedia', 'LibMediaCodecs')
        self.run('image-libraries', 'gc/clients/build.py', *clients, '--out', self.images,
                 '--libraries', 'LibImageDecoders', '--image-decoder-header', self.header('libimagedecoders_rust'))
        self.run('web', 'web/build.py', *arch, '--source', self.source, '--out', self.web,
                 '--gc-build', self.gc / 'build.json', '--ipc-build', self.ipc / 'build.json',
                 '--rust-build', rust_web / 'build.json', '--dependency', self.js / 'build.json',
                 '--dependency', self.clients / 'build.json', '--dependency', self.icu, '--dependency', self.deps, *jobs)
        self.run('compositor', 'compositor/build.py', *arch, '--source', self.source,
                 '--gc-build', self.gc, '--js-build', self.js, '--ipc-build', self.ipc, '--clients-build', self.clients,
                 '--dependency', self.icu, '--dependency', self.deps, *jobs)
        self.run('image-service', 'image-decoder/build.py', *arch, '--source', self.source,
                 '--out', TARGET / 'image-decoder' / self.arch, '--gc-build', self.gc, '--ipc-build', self.ipc,
                 '--js-build', self.js, '--clients-build', self.clients, '--images-build', self.images,
                 '--web-build', self.web, *jobs)
        self.run('network', 'network/build.py', *arch, '--out', TARGET / 'network' / self.arch, '--gc', self.gc)
        self.run('curl', 'network/curl.py', *arch, '--out', TARGET / 'curl' / self.arch, *jobs)
        self.run('request-service', 'network/requestserver/build.py', *arch,
                 '--out', TARGET / 'requestserver' / self.arch, '--gc', self.gc, '--ipc', self.ipc,
                 '--clients', self.clients, '--js', self.js, '--web', self.web, *jobs)
        self.run('web-content', 'web/build-service.py', *arch, *jobs)
        self.run('media-services', 'media-services/build.py', *arch, '--source', self.source,
                 '--out', TARGET, '--gc-build', self.gc, '--ipc-build', self.ipc, '--js-build', self.js,
                 '--clients-build', self.clients, '--media-build', self.media, '--web-build', self.web, *jobs)
        for package in ['compositor-service', 'image-decoder-service', 'request-service', 'media-services']:
            self.rust(package)
        self.run('webrtc-source', 'network/webrtc/prepare.py')
        self.rust('webrtc-service')
        self.run('application', 'application/build.py', *arch, '--out', self.out / 'application')
        self.run('web-content-executable', 'application/build.py', *arch, '--web-content', '--out', self.out / 'web-content-executable')
        self.run('resources', 'resources/pack.py')
        spec = importlib.util.spec_from_file_location('native_elf', REPO / 'dross/toolchain/elf.py')
        elf = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(elf)
        self.record['programs'] = {}
        for name in ['oscar-ladybird', *['oscar-ladybird-' + suffix for suffix in
            ['compositor', 'request-server', 'image-decoder', 'web-content', 'media-server', 'audio-server', 'video-decoder', 'web-rtc']]]:
            path = TARGET / f'runtime-js/cargo/{self.arch}-unknown-dross/release' / name
            self.record['programs'][name] = {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest(),
                                              'elf': elf.check(path, self.arch)}
        self.record['complete'] = True
        bundle = TARGET / 'resources/ladybird-resources'
        self.record['resources'] = {'path': str(bundle), 'sha256': hashlib.sha256(bundle.read_bytes()).hexdigest()}
        if inputs() != self.record['inputs']:
            self.record['complete'] = False
            self.save()
            raise SystemExit('build inputs changed; rerun against stable source')
        self.save()
        (TARGET / f'build-{self.arch}.json').write_text(json.dumps(self.record, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--out', type=Path, help='New retained evidence directory; defaults to primary results/ladybird/builds/')
    parser.add_argument('-j', '--jobs', type=int, default=os.environ.get('CARGO_BUILD_JOBS', 4))
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error('--jobs must be positive')
    out = args.out or primary_checkout() / 'results/ladybird/builds' / (datetime.datetime.now(datetime.UTC).strftime('%Y%m%dT%H%M%S%fZ') + '-' + args.arch)
    if 'target' in out.resolve().parts:
        parser.error('retain build evidence outside target/')
    out.mkdir(parents=True, exist_ok=False)
    TARGET.mkdir(parents=True, exist_ok=True)
    # Every architecture shares the prepared Rust source and Cargo dependency tree.
    with (TARGET / 'build.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        identity = inputs()
        stamp = TARGET / f'build-{args.arch}.json'
        previous = json.loads(stamp.read_text()) if stamp.exists() else {}
        artifacts = [*previous.get('programs', {}).values(), previous.get('resources', {})]
        if (previous.get('complete') and previous.get('inputs') == identity
            and all(Path(item.get('path', '')).is_file() and hashlib.sha256(Path(item['path']).read_bytes()).hexdigest() == item['sha256'] for item in artifacts)):
            (out / 'build.json').write_text(json.dumps({'arch': args.arch, 'reused_verified_build': str(stamp),
                'programs': previous['programs'], 'resources': previous['resources'], 'inputs': identity}, indent=2) + '\n')
        else:
            Build(args.arch, out.resolve(), args.jobs, identity).compile()
    print('Native Ladybird build evidence:', out)


if __name__ == '__main__':
    main()
