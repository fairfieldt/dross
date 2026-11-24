#!/usr/bin/env python3
"""Build the original ImageDecoder service handlers with native IPC."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SDK = ROOT.parents[1] / 'toolchain'


def build(args):
    spec = importlib.util.spec_from_file_location('ladybird_prepare', ROOT / 'prepare.py')
    prepare = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(prepare)
    source = prepare.prepare(args.source)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / 'build.json').unlink(missing_ok=True)
    manifests = {name: json.loads((path / 'build.json').read_text()) for name, path in [
        ('gc', args.gc_build), ('clients', args.clients_build), ('images', args.images_build)]}
    for name, value in manifests.items():
        if value['arch'] != args.arch:
            raise ValueError(f'{name} architecture mismatch')
    includes = [args.images_build / 'source', args.clients_build / 'source',
                args.ipc_build / 'source', args.gc_build / 'source', args.gc_build / 'ak/source',
                args.js_build / 'source', args.web_build / 'source', args.web_build / 'codegen/Services',
                args.web_build / 'Services', source / 'Services', source / 'Libraries']
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic',
             '-ffunction-sections', '-fdata-sections', '-fno-omit-frame-pointer',
             '-D_GNU_SOURCE', '-DNDEBUG', '-Wno-user-defined-literals', '-Wno-unknown-warning-option']
    if args.arch == 'x86_64':
        flags.append('-mno-red-zone')
    flags += ['-I' + str(path) for path in includes]
    sources = [source / 'Services/ImageDecoder' / name for name in ['ConnectionFromClient.cpp', 'ControlConnection.cpp']]
    sources.append(HERE / 'service.cpp')
    objects = args.out / 'objects'
    objects.mkdir(exist_ok=True)
    commands = [[SDK / 'mesa/compiler.py', '--cxx', '--dross-arch=' + args.arch, *flags,
                 '-c', path, '-o', objects / (path.stem + '.o')] for path in sources]
    def run(command):
        print(' '.join(map(str, command)), flush=True)
        subprocess.run(list(map(str, command)), check=True)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(run, commands))
    archive = args.out / 'libimagedecoderservice.a'
    archive.unlink(missing_ok=True)
    run(['zig', 'ar', 'rcs', archive, *[command[-1] for command in commands]])
    manifest = {'arch': args.arch, 'source': str(source), 'includes': list(map(str, includes)),
                'archives': {'imagedecoderservice': str(archive)},
                'gc_manifest': str(args.gc_build / 'build.json'),
                'ipc_manifest': str(args.ipc_build / 'build.json'),
                'js_manifest': str(args.js_build / 'build.json'),
                'clients_manifest': str(args.clients_build / 'build.json'),
                'images_manifest': str(args.images_build / 'build.json'),
                'web_manifest': str(args.web_build / 'build.json'),
                'source_sha256': {str(path): hashlib.sha256(path.read_bytes()).hexdigest() for path in sources},
                'archive_sha256': hashlib.sha256(archive.read_bytes()).hexdigest(),
                'commands': [list(map(str, command)) for command in commands]}
    (args.out / 'build.json').write_text(json.dumps(manifest, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['source', 'out', 'gc-build', 'ipc-build', 'js-build', 'clients-build', 'images-build', 'web-build']:
        parser.add_argument('--' + name, type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
    parser.add_argument('-j', '--jobs', type=int, default=3)
    build(parser.parse_args())
