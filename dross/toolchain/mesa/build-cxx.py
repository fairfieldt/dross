#!/usr/bin/env python3
"""Build pinned libc++ and libc++abi support over the native Dross C runtime."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
parser.add_argument('--out-dir', type=Path, help='Disposable directory for objects and libnativecxx.a')
parser.add_argument('--pic', action='store_true',
                    help='position-independent, for a Mesa tree whose driver goes into a GPU driver module (../driver-module)')
args = parser.parse_args()
default_out = ROOT/'target/native-graphics'/('cxx' if args.arch == 'x86_64' else f'cxx-{args.arch}')
OUT = args.out_dir.resolve() if args.out_dir else default_out
OUT.mkdir(parents=True, exist_ok=True)
sys.path.insert(0, str(ROOT))
from prepare import write_changed
zig_env = json.loads(subprocess.check_output(['zig', 'env']))
if zig_env['version'] != '0.14.1':
    raise SystemExit('The native C++ runtime requires Zig 0.14.1.')
zig = Path(zig_env['lib_dir'])
cpp = zig/'libcxx'
names = ['new', 'new_handler', 'new_helpers', 'string', 'hash', 'vector', 'memory',
         'algorithm', 'atomic', 'mutex', 'mutex_destructor', 'system_error', 'error_category',
         'stdexcept', 'exception', 'verbose_abort', 'call_once', 'condition_variable',
         'condition_variable_destructor', 'shared_mutex', 'thread', 'future', 'chrono',
         'ios', 'ios.instantiations', 'iostream', 'ostream', 'locale', 'memory_resource']
abi_names = ['private_typeinfo', 'stdlib_typeinfo', 'stdlib_exception', 'stdlib_stdexcept',
             'cxa_aux_runtime', 'cxa_noexception', 'cxa_default_handlers', 'cxa_handlers',
             'abort_message']
sources = [cpp/'src'/f'{name}.cpp' for name in names]
sources += [zig/'libcxxabi/src'/f'{name}.cpp' for name in abi_names]
# Keep the native guard/park and process-termination ABI providers. Do not also
# compile libc++abi's cxa_guard/cxa_virtual, which define those same symbols.
sources.append(ROOT/'c-runtime/c/cxxabi.cpp')
# SpiderMonkey's ICU units require real RTTI. Select the matching libc++abi
# exception-pointer/handler implementations instead of libc++'s unimplemented
# fallback. The existing native no-C++-exceptions build contract is preserved.
flags = ['-O2', '-std=c++23', '-fno-exceptions', '-frtti',
         '-ffunction-sections', '-fdata-sections', '-D_LIBCPP_BUILDING_LIBRARY',
         '-D_LIBCXXABI_BUILDING_LIBRARY', '-DLIBCXX_BUILDING_LIBCXXABI',
         '-D_LIBCPP_ENABLE_EXPERIMENTAL', '-DNDEBUG', '-I'+str(cpp/'src')]
if args.arch == 'x86_64':
    flags += ['-mno-red-zone']
if args.pic:
    flags += ['-fPIC']
objects = []
commands = []
for source in sources:
    obj = OUT/(source.stem+'.o')
    command = [
        str(HERE/'compiler.py'), '--cxx', f'--dross-arch={args.arch}', *flags,
        '-c', str(source), '-o', str(obj),
    ]
    commands.append(command)
    subprocess.run(command, check=True)
    objects.append(obj)
archive = OUT/'libnativecxx.a'
temporary = OUT/'.libnativecxx.a'
temporary.unlink(missing_ok=True)
try:
    subprocess.run(['zig', 'ar', 'crs', str(temporary), *[str(p) for p in objects]], check=True)
    write_changed(archive, temporary.read_bytes())
finally:
    temporary.unlink(missing_ok=True)
(OUT/'sources.json').write_text(json.dumps([
    {'path': str(p), 'sha256': hashlib.sha256(p.read_bytes()).hexdigest()} for p in sources
], indent=2)+'\n')
(OUT/'configuration.json').write_text(json.dumps({
    'arch': args.arch, 'zig': zig_env['version'],
    'compiler_sha256': hashlib.sha256((HERE/'compiler.py').read_bytes()).hexdigest(),
    'builder_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
    'cxxflags': [*flags, '-femulated-tls'], 'commands': commands,
    'vendor_headers': {str(p.relative_to(zig)): hashlib.sha256(p.read_bytes()).hexdigest()
                       for directory in [cpp/'include', cpp/'src', zig/'libcxxabi/include', zig/'libcxxabi/src']
                       for p in sorted(directory.rglob('*')) if p.is_file() and p.suffix != '.cpp'},
    'native_headers': {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest()
                       for p in sorted((ROOT/'c-runtime/include').rglob('*')) if p.is_file()},
}, indent=2)+'\n')
