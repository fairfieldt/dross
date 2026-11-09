#!/usr/bin/env python3
"""Compile with musl's type headers; link only the native dross C runtime."""
import json
import os
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parents[1]
zig = json.loads(subprocess.check_output(['zig', 'env']))
if zig['version'] != '0.14.1':
    raise SystemExit('The native C prototype requires Zig 0.14.1.')
ziglib = Path(zig['lib_dir'])
args = sys.argv[1:]
cpp = bool(args and args[0] == '--cxx')
if cpp:
    args.pop(0)
args = [arg for arg in args if not arg.startswith('--target=')]
# The target selects compile-time types and headers, never a Linux runtime.
command = [
    'zig', 'c++' if cpp else 'cc', '-target', 'x86_64-linux-musl',
    '-ffreestanding', '-ffunction-sections', '-fdata-sections', '-fno-stack-protector', '-femulated-tls', '-fno-builtin',
    '-D_LIBCPP_HAS_THREAD_API_PTHREAD', '-U__linux__', '-D__dross__',
    '-isystem', str(ziglib/'libc/include/x86_64-linux-musl'),
    '-isystem', str(ziglib/'libc/include/generic-musl'),
    '-I'+str(root/'c-runtime/include'),
]
if not any(arg.endswith(('.s', '.S')) for arg in args):
    command += ['-include', str(root/'c-runtime/include/pthread.h')]
compile_only = ['-c', '-E', '-S', '--version', '-v', '-fsyntax-only', '-dM', '-dumpmachine', '--print-search-dirs']
if not any(arg in args for arg in compile_only):
    command += ['-nostdlib', '-Wl,-e,_start', '-Wl,-T,'+str(root.parent/'user/user.ld'), '-Wl,--gc-sections']
    args = [arg for arg in args if arg not in ['-pthread', '-lm', '-lc', '-lrt']]
    args += [str(root/'target/build/x86_64-unknown-dross/release/libdross_c_runtime.a')]
os.execvp(command[0], command+args)
