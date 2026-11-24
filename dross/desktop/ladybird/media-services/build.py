#!/usr/bin/env python3
"""Compile the original media, audio and video helper services for Dross."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SDK = ROOT.parents[1] / 'toolchain'
SERVICES = {'media': 'MediaServer', 'audio': 'AudioServer', 'video-decoder': 'VideoDecoderServer'}


def build(args):
    spec = importlib.util.spec_from_file_location('ladybird_prepare', ROOT / 'prepare.py')
    prepare = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(prepare)
    source = prepare.prepare(args.source)
    inputs = {key: getattr(args, key + '_build') for key in ['gc', 'ipc', 'js', 'clients', 'media', 'web']}
    for name, path in inputs.items():
        if json.loads((path / 'build.json').read_text())['arch'] != args.arch:
            raise ValueError(f'{name}: architecture mismatch')
    includes = [args.media_build / 'source', args.clients_build / 'source', args.ipc_build / 'source',
                args.gc_build / 'source', args.gc_build / 'ak/source', args.js_build / 'source',
                args.web_build / 'source', args.web_build / 'codegen/Services', args.web_build / 'Services',
                ROOT / 'target/native-deps' / args.arch / 'install/include',
                source / 'Libraries', source / 'Services']
    common = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic', '-ffunction-sections',
              '-fdata-sections', '-fno-omit-frame-pointer', '-D_GNU_SOURCE', '-DNDEBUG',
              '-Wno-user-defined-literals', '-Wno-unknown-warning-option', *['-I' + str(path) for path in includes]]
    if args.arch == 'x86_64':
        common.append('-mno-red-zone')
    def run(command):
        print(' '.join(map(str, command)), flush=True)
        subprocess.run(list(map(str, command)), check=True)
    for service in args.services:
        name = SERVICES[service]
        out = args.out / service / args.arch
        objects = out / 'objects'
        objects.mkdir(parents=True, exist_ok=True)
        (out / 'build.json').unlink(missing_ok=True)
        cmake = (source / 'Services' / name / 'CMakeLists.txt').read_text()
        files = re.search(r'set\(SOURCES\s*\n(.*?)\n\)', cmake, re.S).group(1).split()
        sources = [source / 'Services' / name / filename for filename in [*files, 'main.cpp']]
        sources.append(HERE / 'entry.cpp')
        flags = [*common, '-DLADYBIRD_SERVICE=' + name, '-Dladybird_main=ladybird_' + service.replace('-', '_') + '_main',
                 '-DLADYBIRD_NATIVE_ENTRY=ladybird_' + service.replace('-', '_') + '_entry']
        if service == 'audio':
            flags += ['-DAUDIOSERVER_PLAYBACK_BACKEND=1', '-DAUDIOSERVER_CAPTURE_BACKEND=1', '-DAUDIOSERVER_DEVICE_WATCH=1']
            if (HERE / 'AudioDross.cpp').exists():
                sources.append(HERE / 'AudioDross.cpp')
        commands = [[SDK / 'mesa/compiler.py', '--cxx', '--dross-arch=' + args.arch, *flags,
                     '-c', path, '-o', objects / (str(index) + '-' + path.stem + '.o')] for index, path in enumerate(sources)]
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            list(pool.map(run, commands))
        archive = out / ('lib' + service + '-service.a')
        archive.unlink(missing_ok=True)
        run(['zig', 'ar', 'rcs', archive, *[command[-1] for command in commands]])
        record = {'arch': args.arch, 'service': service, 'source': str(source), 'includes': list(map(str, includes)),
                  'archives': {name: str(archive)}, 'archive_sha256': hashlib.sha256(archive.read_bytes()).hexdigest(),
                  'source_sha256': {str(path): hashlib.sha256(path.read_bytes()).hexdigest() for path in sources},
                  'inputs': {name: str(path / 'build.json') for name, path in inputs.items()},
                  'commands': [list(map(str, command)) for command in commands]}
        (out / 'build.json').write_text(json.dumps(record, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
    for name in ['source', 'out', 'gc-build', 'ipc-build', 'js-build', 'clients-build', 'media-build', 'web-build']:
        parser.add_argument('--' + name, type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument('--services', nargs='+', choices=SERVICES, default=list(SERVICES))
    parser.add_argument('-j', '--jobs', type=int, default=4)
    build(parser.parse_args())
