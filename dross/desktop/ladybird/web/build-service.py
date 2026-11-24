#!/usr/bin/env python3
"""Build the original WebContent service against native engine archives."""
import argparse
import concurrent.futures
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SDK = ROOT.parents[1] / 'toolchain'
spec = importlib.util.spec_from_file_location('web_builder', HERE / 'build.py')
web = importlib.util.module_from_spec(spec)
spec.loader.exec_module(web)


def build(args):
    source = args.source.resolve()
    out = args.out.resolve()
    generated = out / 'source/WebContent'
    generated.mkdir(parents=True, exist_ok=True)
    for path in (source / 'Services/WebContent').rglob('*'):
        if not path.is_file():
            continue
        text = path.read_text()
        if path.name == 'main.cpp':
            # Dross reports fatal faults through the owning process capability;
            # there are no process-wide POSIX handlers to install or override.
            start = text.index('#if !defined(AK_OS_WINDOWS)\n#    include <signal.h>')
            end = text.index('\nstatic ErrorOr<void> connect_to_resource_loader', start)
            text = text[:start] + text[end:]
            text = text.replace('    install_crash_signal_handlers();', '')
        target = generated / path.relative_to(source / 'Services/WebContent')
        target.parent.mkdir(parents=True, exist_ok=True)
        if not target.exists() or target.read_text() != text:
            target.write_text(text)
    manifest = json.loads(args.web_build.read_text())
    if manifest['arch'] != args.arch:
        raise ValueError('Web architecture mismatch')
    includes = [out / 'source', *map(Path, manifest['includes'])]
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic', '-fno-omit-frame-pointer',
             '-D_GNU_SOURCE', '-DNDEBUG', '-DLIBJS_STATIC_DEFINE', '-Wno-user-defined-literals',
             '-Wno-unknown-warning-option', *['-I' + str(path) for path in includes]]
    if args.arch == 'x86_64':
        flags.append('-mno-red-zone')
    cmake = (source / 'Services/WebContent/CMakeLists.txt').read_text()
    names = re.search(r'set\(SOURCES(.*?)\n\)', cmake, re.S).group(1).split()
    paths = [generated / name for name in names] + [generated / 'main.cpp', HERE / 'service-entry.cpp']
    jobs = []
    for index, path in enumerate(paths):
        obj = out / 'objects' / f'{index}-{path.stem}.o'
        obj.parent.mkdir(parents=True, exist_ok=True)
        command = list(map(str, [SDK / 'mesa/compiler.py', '--cxx', '--dross-arch=' + args.arch, *flags,
                                '-MMD', '-MF', obj.with_suffix('.d'), '-c', path, '-o', obj]))
        jobs.append((command, obj, obj.with_suffix('.log')))
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(web.compile_one, jobs))
    archive = out / 'libwebcontentservice.a'
    archive.unlink(missing_ok=True)
    subprocess.run(['zig', 'ar', 'rcs', str(archive), *[str(job[1]) for job in jobs]], check=True)
    (out / 'build.json').write_text(json.dumps({'arch': args.arch, 'includes': list(map(str, includes)),
        'archives': {'webcontentservice': str(archive)}, 'commands': [job[0] for job in jobs]}, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--source', type=Path, default=ROOT / 'target/upstream')
    parser.add_argument('--out', type=Path)
    parser.add_argument('--web-build', type=Path)
    parser.add_argument('-j', '--jobs', type=int, default=4)
    args = parser.parse_args()
    args.out = args.out or ROOT / 'target/webcontent' / args.arch
    args.web_build = args.web_build or ROOT / 'target/web' / args.arch / 'build.json'
    build(args)
