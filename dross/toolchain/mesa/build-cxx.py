#!/usr/bin/env python3
"""Build the libc++ subset needed by the Mesa prototype over native pthreads."""
import hashlib
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = ROOT/'target/native-graphics/cxx'
OUT.mkdir(parents=True, exist_ok=True)
zig = Path(json.loads(subprocess.check_output(['zig', 'env']))['lib_dir'])
cpp = zig/'libcxx'
names = ['new', 'new_handler', 'new_helpers', 'string', 'hash', 'vector', 'memory', 'algorithm', 'atomic', 'mutex', 'mutex_destructor', 'system_error', 'stdexcept', 'exception', 'verbose_abort']
sources = [cpp/'src'/f'{name}.cpp' for name in names]
sources.append(ROOT/'c-runtime/c/cxxabi.cpp')
objects = []
for source in sources:
    obj = OUT/(source.stem+'.o')
    command = [
        str(HERE/'compiler.py'), '--cxx', '-O2', '-std=c++23',
        '-fno-exceptions', '-fno-rtti', '-ffunction-sections', '-fdata-sections',
        '-D_LIBCPP_BUILDING_LIBRARY', '-D_LIBCPP_ENABLE_EXPERIMENTAL', '-DNDEBUG',
        '-I'+str(cpp/'src'), '-c', str(source), '-o', str(obj),
    ]
    subprocess.run(command, check=True)
    objects.append(obj)
archive = OUT/'libnativecxx.a'
archive.unlink(missing_ok=True)
subprocess.run(['zig', 'ar', 'crs', str(archive), *[str(p) for p in objects]], check=True)
(OUT/'sources.json').write_text(json.dumps([
    {'path': str(p), 'sha256': hashlib.sha256(p.read_bytes()).hexdigest()} for p in sources
], indent=2)+'\n')
