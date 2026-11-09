#!/usr/bin/env python3
"""Configure the native RADV prototype against the native runtime archive."""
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
    command.append('--wipe')
options = [
    'b_ndebug=true', 'llvm=disabled', 'amd-use-llvm=false', 'gallium-drivers=[]',
    'vulkan-drivers=amd', 'platforms=[]', 'egl=disabled', 'gbm=disabled',
    'glx=disabled', 'opengl=false', 'gles1=disabled', 'gles2=disabled',
    'xmlconfig=disabled', 'zstd=disabled', 'zlib=disabled', 'expat=disabled',
    'valgrind=disabled', 'libunwind=disabled', 'lmsensors=disabled',
    'build-tests=false', 'video-codecs=[]', 'tools=[]', 'shader-cache=disabled',
    'vulkan-layers=[]',
]
command.extend('-D'+option for option in options)
(LOG/'mesa-configure-command.json').write_text(json.dumps(command, indent=2)+'\n')
with (LOG/'mesa-configure.log').open('w') as log:
    raise SystemExit(subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT).returncode)
