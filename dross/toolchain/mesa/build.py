#!/usr/bin/env python3
"""Build the isolated x86_64 native Mesa prototype from verified upstream inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = ROOT / 'target/native-graphics'
LOG = ROOT.parents[1] / 'results/native-graphics'
INPUTS = [
    ('mesa-26.1.6', 'tar.xz', 'https://archive.mesa3d.org/mesa-26.1.6.tar.xz',
     '5296b88a0f1e012e2cb9ada150a2bbadf728ca81e5a4fb2ab43c83a4d2158606'),
    ('libdrm-2.4.131', 'tar.xz', 'https://dri.freedesktop.org/libdrm/libdrm-2.4.131.tar.xz',
     '45ba9983b51c896406a3d654de81d313b953b76e6391e2797073d543c5f617d5'),
    ('glslang-16.6.0', 'tar.gz', 'https://codeload.github.com/KhronosGroup/glslang/tar.gz/refs/tags/16.6.0',
     '9c09b901149c729df745057dafa815278aaa101b84d2b6e14f16a42de52f97f2'),
]

def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def run(command, name, *, env=None, cwd=None):
    print(name, flush=True)
    (LOG / f'{name}-command.json').write_text(json.dumps([str(s) for s in command], indent=2)+'\n')
    with (LOG / f'{name}.log').open('w') as log:
        result = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, env=env, cwd=cwd)
    if result.returncode:
        print((LOG / f'{name}.log').read_text()[-12000:], file=sys.stderr)
        raise SystemExit(result.returncode)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--jobs', type=int, default=4)
    parser.add_argument('--clean', action='store_true', help='recreate generated source and Meson build directories')
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error('--jobs must be positive')
    LOG.mkdir(parents=True, exist_ok=True)
    for name in ['sources', 'source', 'host-tools']:
        (OUT / name).mkdir(parents=True, exist_ok=True)
    zig = json.loads(subprocess.check_output(['zig', 'env']))
    if zig['version'] != '0.14.1':
        raise SystemExit('This prototype pins Zig 0.14.1, including its musl headers and libc++ sources.')
    source_records = []
    for name, extension, url, digest in INPUTS:
        archive = OUT / 'sources' / f'{name}.{extension}'
        if not archive.exists():
            temporary = archive.with_suffix(archive.suffix+'.download')
            urllib.request.urlretrieve(url, temporary)
            if sha(temporary) != digest:
                raise SystemExit(f'Hash mismatch: {url}')
            temporary.replace(archive)
        if sha(archive) != digest:
            raise SystemExit(f'Hash mismatch: {archive}')
        patch = HERE / 'patches' / f'{name}.patch'
        stamp = OUT / 'source' / f'.{name}.json'
        record = {'url': url, 'sha256': digest, 'patch_sha256': sha(patch) if patch.exists() else None}
        source = OUT / 'source' / name
        if args.clean or not stamp.exists() or json.loads(stamp.read_text()) != record:
            if source.exists():
                shutil.rmtree(source)
            with tarfile.open(archive) as tar:
                tar.extractall(OUT / 'source', filter='data')
            if patch.exists():
                with patch.open() as changes:
                    subprocess.run(['patch', '-p1'], stdin=changes, cwd=source, check=True)
            stamp.write_text(json.dumps(record, indent=2)+'\n')
        source_records.append({'name': name, **record})
    venv = OUT / 'host-tools/venv'
    if not (venv / 'bin/python').exists():
        run([sys.executable, '-m', 'venv', str(venv)], 'host-venv')
    run([str(venv/'bin/pip'), 'install', 'meson==1.8.5', 'mako==1.3.10', 'pyyaml==6.0.3', 'packaging==25.0', 'MarkupSafe==3.0.4'], 'host-packages')
    glslang = OUT / 'host-tools/glslang'
    run(['cmake', '-S', str(OUT/'source/glslang-16.6.0'), '-B', str(glslang), '-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release', '-DENABLE_OPT=OFF', '-DENABLE_GLSLANG_BINARIES=ON', '-DBUILD_TESTING=OFF'], 'glslang-configure')
    run(['cmake', '--build', str(glslang), '-j', str(args.jobs)], 'glslang-build')
    bins = OUT/'host-tools/bin'
    bins.mkdir(exist_ok=True)
    validator = bins/'glslangValidator'
    if validator.is_symlink():
        validator.unlink()
    validator.symlink_to('../glslang/StandAlone/glslang')
    compiler = str(HERE/'compiler.py')
    cross = f'''[binaries]
c = ['{compiler}']
cpp = ['{compiler}', '--cxx']
ar = ['{shutil.which('zig')}', 'ar']
strip = ['{shutil.which('zig')}', 'objcopy']
pkg-config = ['pkg-config']
[host_machine]
system = 'dross'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
[properties]
needs_exe_wrapper = true
[built-in options]
c_args = ['-D_GNU_SOURCE']
cpp_args = ['-D_GNU_SOURCE', '-fno-exceptions', '-fno-rtti']
default_library = 'static'
'''
    (OUT/'cross.ini').write_text(cross)
    env = dict(os.environ)
    # Homebrew's bison precedes macOS's old system bison when available.
    env['PATH'] = f'{bins}:{venv}/bin:/opt/homebrew/opt/bison/bin:'+env['PATH']
    env.update(PKG_CONFIG_LIBDIR=str(OUT/'stage/usr/lib/pkgconfig'), PKG_CONFIG_SYSROOT_DIR=str(OUT/'stage'))
    run([sys.executable, str(ROOT/'build.py'), str(ROOT/'c-runtime/Cargo.toml')], 'c-staticlib-build', env=env)
    # RADV goes into a driver module, so its C++ runtime is position-independent.
    run([sys.executable, str(HERE/'build-cxx.py'), '--pic'], 'cxx-build', env=env)
    drm = OUT/'build-drm'
    mesa = OUT/'build-mesa'
    if args.clean:
        for path in [drm, mesa, OUT/'stage']:
            if path.exists():
                shutil.rmtree(path)
    options = ['intel=disabled', 'radeon=disabled', 'amdgpu=enabled', 'nouveau=disabled', 'vmwgfx=disabled', 'omap=disabled', 'exynos=disabled', 'freedreno=disabled', 'tegra=disabled', 'vc4=disabled', 'etnaviv=disabled', 'cairo-tests=disabled', 'man-pages=disabled', 'valgrind=disabled', 'freedreno-kgsl=false', 'install-test-programs=false', 'udev=false', 'tests=false']
    command = ['meson', 'setup', str(drm), str(OUT/'source/libdrm-2.4.131'), '--cross-file', str(OUT/'cross.ini'), '--prefix', '/usr', '--libdir', 'lib', '--buildtype', 'release']
    if (drm/'meson-private/coredata.dat').exists():
        command.append('--wipe')
    run(command+['-D'+s for s in options], 'drm-configure', env=env)
    run(['ninja', '-j', str(args.jobs), '-C', str(drm)], 'drm-build', env=env)
    run(['meson', 'install', '-C', str(drm), '--destdir', str(OUT/'stage')], 'drm-install', env=env)
    run([sys.executable, str(HERE/'configure.py')], 'configure', env=env)
    run(['ninja', '-j', str(args.jobs), '-C', str(mesa), 'src/amd/vulkan/libvulkan_radeon.a'], 'mesa-build', env=env)
    run([sys.executable, str(ROOT/'build.py'), str(ROOT/'mesa-smoke/Cargo.toml')], 'mesa-smoke-build', env=env)
    run([sys.executable, str(ROOT/'build.py'), str(ROOT/'mesa-frame/Cargo.toml')], 'mesa-frame-build', env=env)
    (LOG/'inputs.json').write_text(json.dumps({'zig': zig['version'], 'sources': source_records}, indent=2)+'\n')
    print(ROOT/'target/build/x86_64-unknown-dross/release/dross-mesa-smoke')

if __name__ == '__main__':
    main()
