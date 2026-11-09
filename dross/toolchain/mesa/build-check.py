#!/usr/bin/env python3
"""Compile the fixture with the exact configured ACO headers and feature flags."""
import json
from pathlib import Path
import shlex
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
build = ROOT/'target/native-graphics/build-mesa'
entry = next(e for e in json.loads((build/'compile_commands.json').read_text())
             if e['file'].endswith('/aco_interface.cpp'))
result = []
skip = False
for arg in shlex.split(entry['command']):
    if skip:
        skip = False
        continue
    if arg in ['-o', '-MF', '-MQ']:
        skip = True
        continue
    if arg in ['-c', '-MD'] or arg.endswith('/aco_interface.cpp'):
        continue
    result.append(arg)
output = Path(sys.argv[1])
output.mkdir(parents=True, exist_ok=True)
source = Path(sys.argv[2]) if len(sys.argv)>2 else ROOT/'mesa-smoke/check.cpp'
result += ['-c', str(source), '-o', str(output/'check.o')]
subprocess.run(result, cwd=entry['directory'], check=True)
archive = output/'libmesa_check.a'
archive.unlink(missing_ok=True)
subprocess.run(['zig', 'ar', 'crs', str(archive), str(output/'check.o')], check=True)
