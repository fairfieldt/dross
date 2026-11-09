#!/usr/bin/env python3
"""Configure the native RADV prototype against the native runtime archive."""
import hashlib
import json
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = ROOT/'target/native-graphics'
LOG = ROOT.parents[1]/'results/native-graphics'
LOG.mkdir(parents=True, exist_ok=True)
env = dict(os.environ)
env['PATH'] = f'{OUT}/host-tools/bin:{OUT}/host-tools/venv/bin:/opt/homebrew/opt/bison/bin:'+env['PATH']
env.update(PKG_CONFIG_LIBDIR=str(OUT/'stage/usr/lib/pkgconfig'), PKG_CONFIG_SYSROOT_DIR=str(OUT/'stage'))
command = [
    'meson', 'setup', str(OUT/'build-mesa'), str(OUT/'source/mesa-26.1.6'),
    '--cross-file', str(OUT/'cross.ini'), '--prefix', '/usr', '--libdir', 'lib',
    '--buildtype', 'release',
]
if (OUT/'build-mesa/meson-private/coredata.dat').exists():
    command.append('--reconfigure')
options = [
    'b_ndebug=true', 'llvm=disabled', 'amd-use-llvm=false', 'gallium-drivers=[]',
    'vulkan-drivers=amd', 'platforms=[]', 'egl=disabled', 'gbm=disabled',
    'glx=disabled', 'opengl=false', 'gles1=disabled', 'gles2=disabled',
    'xmlconfig=disabled', 'zstd=disabled', 'zlib=disabled', 'expat=disabled',
    'valgrind=disabled', 'libunwind=disabled', 'lmsensors=disabled',
    'build-tests=false', 'video-codecs=[]', 'tools=[]', 'shader-cache=disabled',
    'vulkan-layers=[]',
]
# Native images have no dl_iterate_phdr/dlopen build-id discovery. Supply RADV's
# supported override from the pinned inputs and all native runtime/build sources.
identity_files = [*HERE.rglob('*.py'), *HERE.joinpath('patches').glob('*.patch'),
                  *ROOT.joinpath('c-runtime/src').rglob('*.rs'),
                  *ROOT.joinpath('c-runtime/c').glob('*'),
                  *ROOT.joinpath('c-runtime/include').glob('*'),
                  ROOT/'c-runtime/build.rs', ROOT/'c-runtime/Cargo.toml', ROOT/'c-runtime/Cargo.lock',
                  *OUT.joinpath('sources').glob('*.tar.*')]
identity_inputs = {str(path.relative_to(ROOT)): hashlib.sha256(path.read_bytes()).hexdigest()
                   for path in sorted(identity_files) if path.is_file() and not path.name.startswith("._")}
identity_record = {'files': identity_inputs, 'compiler': 'zig-0.14.1', 'target': 'x86_64', 'options': options.copy()}
identity = hashlib.sha256(json.dumps(identity_record, sort_keys=True).encode()).hexdigest()
options.append('radv-build-id='+identity)
(LOG/'native-build-id.json').write_text(json.dumps({'radv_build_id': identity, **identity_record}, indent=2)+'\n')
command.extend('-D'+option for option in options)
(LOG/'mesa-configure-command.json').write_text(json.dumps(command, indent=2)+'\n')
with (LOG/'mesa-configure.log').open('w') as log:
    raise SystemExit(subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT).returncode)
