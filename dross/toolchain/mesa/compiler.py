#!/usr/bin/env python3
"""Compile with musl's type headers; link only the native dross C runtime."""
import json
import os
from pathlib import Path
import subprocess
import sys

from gpu_namespace import object_output, objcopy_tool, read_map, rewrite_object

root = Path(__file__).resolve().parents[1]
args = []
arch = 'x86_64'
cpp = False
selected_arch = False
text_preprocess = False
gpu_map = None
gpu_objcopy = None
runtime_archive = None
for arg in sys.argv[1:]:
    if arg == '--cxx':
        cpp = True
    elif arg == '--dross-text-preprocess':
        text_preprocess = True
    elif arg.startswith('--dross-arch='):
        if selected_arch:
            raise SystemExit('Specify --dross-arch only once.')
        arch = arg.split('=', 1)[1]
        selected_arch = True
    elif arg.startswith('--dross-gpu-namespace='):
        if gpu_map is not None:
            raise SystemExit('Specify --dross-gpu-namespace only once.')
        gpu_map = Path(arg.split('=', 1)[1])
    elif arg.startswith('--dross-gpu-objcopy='):
        if gpu_objcopy is not None:
            raise SystemExit('Specify --dross-gpu-objcopy only once.')
        gpu_objcopy = arg.split('=', 1)[1]
    elif arg.startswith('--dross-runtime-archive='):
        if runtime_archive is not None:
            raise SystemExit('Specify --dross-runtime-archive only once.')
        runtime_archive = Path(arg.split('=', 1)[1])
    elif not arg.startswith('--target='):
        args.append(arg)
if text_preprocess and '-E' not in args:
    raise SystemExit('--dross-text-preprocess requires preprocessor-only -E.')
if arch not in ['x86_64', 'aarch64', 'riscv64']:
    raise SystemExit('Native Mesa supports --dross-arch=x86_64, aarch64 or riscv64.')
if runtime_archive is not None and (not runtime_archive.is_absolute() or not runtime_archive.is_file()):
    raise SystemExit('--dross-runtime-archive must name an existing absolute native archive.')
try:
    if gpu_objcopy is not None and gpu_map is None:
        raise ValueError('--dross-gpu-objcopy requires --dross-gpu-namespace')
    if gpu_map is not None:
        read_map(gpu_map)
        gpu_output = object_output(args)
        gpu_objcopy = objcopy_tool(gpu_objcopy) if gpu_output is not None else None
except ValueError as error:
    raise SystemExit(str(error)) from error
zig = json.loads(subprocess.check_output(['zig', 'env']))
if zig['version'] != '0.14.1':
    raise SystemExit('The native C prototype requires Zig 0.14.1.')
ziglib = Path(zig['lib_dir']).resolve()
# The target selects compile-time types and headers, never a Linux runtime.
command = [
    'zig', 'c++' if cpp else 'cc', '-target', f'{arch}-linux-musl',
    '-ffreestanding', '-ffunction-sections', '-fdata-sections', '-fno-stack-protector', '-femulated-tls', '-fno-builtin',
    '-D_LIBCPP_HAS_THREAD_API_PTHREAD', '-U__linux__', '-U__linux', '-Ulinux', '-U__gnu_linux__', '-D__dross__',
    '-isystem', str(ziglib/f'libc/include/{arch}-linux-musl'),
    '-isystem', str(ziglib/'libc/include/generic-musl'),
    '-I'+str(root/'c-runtime/include'),
]
if arch == 'riscv64':
    # Matches the RV64GC native target, without host-specific or vector features.
    command += ['-mcpu=baseline_rv64']
# Text generators use the preprocessor without C/C++ declarations. Keep native
# pthread layouts forced for actual compilation, configuration and bindings.
if not text_preprocess and not any(arg.endswith(('.s', '.S')) for arg in args):
    command += ['-include', str(root/'c-runtime/include/pthread.h')]
compile_only = ['-c', '-E', '-S', '--version', '-v', '-fsyntax-only', '-dM', '-dumpmachine', '--print-search-dirs']
if not any(arg in args for arg in compile_only):
    command += ['-nostdlib', '-Wl,-e,_start', '-Wl,-T,'+str(root.parent/'user/user.ld'), '-Wl,--gc-sections']
    args = [arg for arg in args if arg not in ['-pthread', '-lm', '-lc', '-lrt']]
    args += [str(runtime_archive or root/f'target/build/{arch}-unknown-dross/release/libdross_c_runtime.a')]
if gpu_map is None or gpu_output is None:
    os.execvp(command[0], command+args)
result = subprocess.run(command+args)
if result.returncode:
    raise SystemExit(result.returncode)
try:
    rewrite_object(gpu_output, gpu_map, gpu_objcopy)
except (ValueError, OSError, subprocess.CalledProcessError) as error:
    raise SystemExit(str(error)) from error
