#!/usr/bin/env python3
"""Build Ladybird's AK core against native Dross C/C++; no Linux libraries."""
import argparse
import concurrent.futures
import hashlib
import json
import importlib.util
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
SDK = ROOT / 'dross/toolchain'
DEPS = [
    ('fast-float', 'fastfloat/fast_float', 'v8.3.3', '4dd695f051893c8218faf2ed9871fa4a4990aa6aee2d3190ed7bfa2e83092245'),
    ('simdutf', 'simdutf/simdutf', 'v9.3.3', '441e374e8629bd8469f6d5cde9f0fa17ef3ad158aeb077791606d8aa73b565ef'),
    ('zmij', 'vitaut/zmij', 'v1.2', '13e11c9309fab358d5b6f656050e4f3efa1d20ecf15958ae9055382d07b0268f'),
]

def run(cmd):
    print(' '.join(map(str, cmd)), flush=True)
    subprocess.run(list(map(str, cmd)), check=True)

def build(source, out, arch='x86_64', jobs=4):
    spec = importlib.util.spec_from_file_location('ladybird_prepare', HERE.parent/'prepare.py')
    upstream = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(upstream)
    source = upstream.prepare(source)
    spec = importlib.util.spec_from_file_location('ladybird_dependencies', HERE.parent/'dependencies.py')
    dependencies = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(dependencies)
    out.mkdir(parents=True, exist_ok=True)
    deps = out / 'dependencies'
    deps.mkdir(exist_ok=True)
    dependency_staging = tempfile.TemporaryDirectory(prefix='prepare-', dir=deps)
    prepared_dependencies = Path(dependency_staging.name)
    for name, repo, tag, expected in DEPS:
        archive = deps / (name+'.tar.gz')
        if not archive.exists():
            archive.write_bytes(urllib.request.urlopen(f'https://codeload.github.com/{repo}/tar.gz/refs/tags/{tag}', timeout=60).read())
        if hashlib.sha256(archive.read_bytes()).hexdigest() != expected:
            raise SystemExit(f'{archive}: SHA-256 mismatch')
        dest = prepared_dependencies / name
        # Recreate disposable sources from authenticated bytes; a cached header
        # edited after extraction must not silently change the next build.
        dest.mkdir()
        with tarfile.open(archive) as tar:
            prefix = tar.getmembers()[0].name + '/'
            for entry in tar.getmembers():
                if entry.name.startswith(prefix):
                    entry.name = entry.name[len(prefix):]
                    tar.extract(entry, dest, filter='data')
    # vcpkg's pinned zmij overlay fixes declarations rejected by clang 19.
    zmij = prepared_dependencies/'zmij/zmij.h'
    data = zmij.read_text()
    for name, size in [('minor',28), ('major',25), ('fixups',21)]:
        data = data.replace(name+'[] =', name+f'[{size}] =')
    zmij.write_text(data)
    dependencies.publish_tree(prepared_dependencies, deps)
    dependency_staging.cleanup()
    source_staging = tempfile.TemporaryDirectory(prefix='prepare-', dir=out)
    prepared = Path(source_staging.name)
    (prepared/'AK').mkdir(parents=True)
    shutil.copytree(source/'AK', prepared/'AK', dirs_exist_ok=True)
    run(['patch', '-p1', '-d', prepared, '-i', HERE/'native.patch'])
    (prepared/'AK/Backtrace.h').write_text('#pragma once\n')
    debug = (source/'AK/Debug.h.in').read_text()
    (prepared/'AK/Debug.h').write_text(re.sub(r'#\s*cmakedefine01 (\w+)', r'#define \1 0', debug))
    prepared = dependencies.publish_tree(prepared, out/'source')
    source_staging.cleanup()
    names = re.search(r'set\(SOURCES(.*?)\n\)', (source/'AK/CMakeLists.txt').read_text(), re.S).group(1).split()
    # LLVM-libc shared math headers are outside this core probe. Do not replace
    # Ladybird's math semantics with host libm or claim runtime completeness.
    names.remove('MathFunctions.cpp')
    names += ['LexicalPath.cpp', 'ConditionVariablePOSIX.cpp', 'MutexPOSIX.cpp', 'RWLockPOSIX.cpp']
    sources = [prepared/'AK'/name for name in names]
    sources += [deps/'simdutf/src/simdutf.cpp', deps/'zmij/zmij.cc', HERE/'probe.cpp']
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic', '-DNDEBUG', '-Wno-user-defined-literals', '-Wno-unknown-warning-option',
             '-I'+str(prepared), '-I'+str(deps/'fast-float/include'),
             '-I'+str(deps/'simdutf/include'), '-I'+str(deps/'simdutf/src'), '-I'+str(deps/'zmij')]
    if arch == 'x86_64':
        # Zig 0.14.1 rejects simdutf's AVX-512 target attributes. Ivy Bridge uses
        # the upstream Westmere implementation; other portable dispatch stays.
        flags += ['-mno-red-zone', '-DSIMDUTF_IMPLEMENTATION_ICELAKE=0']
    objects = out/'objects'
    objects.mkdir(exist_ok=True)
    commands = [[SDK/'mesa/compiler.py', '--cxx', f'--dross-arch={arch}', *flags, '-c', src, '-o', objects/(src.stem+'.o')] for src in sources]
    with concurrent.futures.ThreadPoolExecutor(jobs) as executor:
        list(executor.map(run, commands))
    archive = out/'libladybird_ak_core.a'
    archive.unlink(missing_ok=True)
    run(['zig', 'ar', 'crs', archive, *[objects/(src.stem+'.o') for src in sources]])
    (out/'build.json').write_text(json.dumps({'arch':arch,'commands':[[str(x) for x in c] for c in commands], 'dependencies': DEPS, 'upstream': upstream.PIN,
        'configuration': 'AK core without LLVM-libc math; native allocator; no process-shared pthread mutexes',
        'port_files': {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in [HERE/'build.py', HERE/'native.patch', HERE/'probe.cpp']}}, indent=2)+'\n')
    return archive

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--arch', default='x86_64', choices=['x86_64','aarch64','riscv64'])
    parser.add_argument('-j', '--jobs', type=int, default=4)
    args = parser.parse_args()
    build(args.source.resolve(), args.out.resolve(), args.arch, args.jobs)
