#!/usr/bin/env python3
"""Compile only the independent GL acceptance fixture against qualified inputs."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
SDK = HERE.parents[1]
spec = importlib.util.spec_from_file_location('coherent_zink', SDK/'mesa/zink/build.py')
zink = importlib.util.module_from_spec(spec)
spec.loader.exec_module(zink)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    root = Path(os.environ['DROSS_HONEYKRISP_ROOT']).resolve()
    record_path = Path(os.environ['DROSS_HONEYKRISP_RECORD']).resolve()
    record = json.loads(record_path.read_text())
    if not record.get('complete') or Path(record['build_root']).resolve() != root:
        raise ValueError('completed coherent Mesa build required')
    frontend = root/'frontend-source'
    for name, expected in json.loads((root/'frontend-content.json').read_text()).items():
        if sha(frontend/name) != expected:
            raise ValueError('changed qualified C frontend input: '+name)
    out = Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    command, directory = zink.frontend_command(root/'build', root/'source/mesa-26.1.6', frontend)
    command += ['-std=c11', '-Wall', '-Wextra', '-Werror', '-c', str(HERE/'acceptance.c'),
                '-o', str(out/'acceptance.o')]
    subprocess.run(command, cwd=directory, check=True, stdout=sys.stderr, stderr=sys.stderr)
    archive = out/'libdross_gl_acceptance.a'
    if archive.exists():
        archive.unlink()
    archive_command = ['zig', 'ar', 'rcs', str(archive), str(out/'acceptance.o')]
    subprocess.run(archive_command, check=True, stdout=sys.stderr, stderr=sys.stderr)
    (out/'acceptance-build.json').write_text(json.dumps({
        'command':command, 'cwd':str(directory), 'archive_command':archive_command,
        'source_sha256':sha(HERE/'acceptance.c'), 'record_sha256':sha(record_path),
        'coherent_native_build_identity':record['native_build_identity'],
        'object_sha256':sha(out/'acceptance.o'), 'archive_sha256':sha(archive),
        'frontend_archive_recompiled':False, 'hardware_operations':0,
    }, indent=2)+'\n')
    print('cargo:rustc-link-search=native='+str(out))
    print('cargo:rustc-link-lib=static=dross_gl_acceptance')
    for path in [record_path, frontend/'include/dross_gl.h', root/'build/compile_commands.json',
                 SDK/'mesa/zink/build.py', SDK/'mesa/compiler.py']:
        print('cargo:rerun-if-changed='+str(path))


if __name__ == '__main__':
    main()
