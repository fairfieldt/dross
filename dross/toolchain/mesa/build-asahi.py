#!/usr/bin/env python3
"""Build the CPU-only native Mesa base for an architecture: libdrm and the C++ runtime, and on AArch64 the
Honeykrisp closure with its private host shader tools. mesa/zink/build.py builds GL on top of it.

This does not initialize a GPU, prepare the Rust SDK, or provide an AGX service.
The runtime archive must come from a separately serialized native SDK build.
"""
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

from gpu_namespace import objcopy_tool, read_map


HERE = Path(__file__).resolve().parent
SDK = HERE.parent
REPO = SDK.parents[1]
PACKAGES = [
    ('mesa-26.1.6', 'https://archive.mesa3d.org/mesa-26.1.6.tar.xz',
     '5296b88a0f1e012e2cb9ada150a2bbadf728ca81e5a4fb2ab43c83a4d2158606'),
    ('libdrm-2.4.131', 'https://dri.freedesktop.org/libdrm/libdrm-2.4.131.tar.xz',
     '45ba9983b51c896406a3d654de81d313b953b76e6391e2797073d543c5f617d5'),
]
PYTHON_PACKAGES = ['meson==1.8.5', 'mako==1.3.10', 'pyyaml==6.0.3',
                   'packaging==25.0', 'MarkupSafe==3.0.4']
HOST_PACKAGES = {'libclc': '0.2.0', 'LLVMSPIRVLib': '20.1.0.0',
                 'SPIRV-Tools': '2025.2.1'}
BASE_OPTIONS = ['b_ndebug=true', 'b_lto=false', 'gallium-drivers=[]',
                'platforms=[]', 'egl=disabled', 'gbm=disabled', 'glx=disabled',
                'opengl=false', 'gles1=disabled', 'gles2=disabled',
                'xmlconfig=disabled', 'zstd=disabled', 'zlib=disabled',
                'expat=disabled', 'valgrind=disabled', 'libunwind=disabled',
                'lmsensors=disabled', 'build-tests=false', 'video-codecs=[]',
                'shader-cache=disabled', 'vulkan-layers=[]']


def sha(path):
    digest = hashlib.sha256()
    with Path(path).open('rb') as stream:
        for data in iter(lambda: stream.read(1 << 20), b''):
            digest.update(data)
    return digest.hexdigest()


def tree_identity(directory):
    result = {}
    for parent, children, files in os.walk(directory):
        children[:] = [name for name in children if name != '__pycache__']
        for name in files:
            if name == '.wraplock':
                continue
            path = Path(parent) / name
            result[str(path.relative_to(directory))] = (
                'symlink:' + str(path.readlink()) if path.is_symlink() else sha(path))
    return result


def archive_identity(path, root):
    path, root = Path(path).resolve(), Path(root).resolve()
    record = {'sha256': sha(path), 'thin_members': {}}
    with path.open('rb') as stream:
        thin = stream.read(8) == b'!<thin>\n'
    if thin:
        members = subprocess.check_output(['zig', 'ar', 't', str(path)],
                                          cwd=path.parent, text=True).splitlines()
        for member in members:
            choices = {candidate.resolve() for candidate in
                       [Path(member), path.parent / member, root / member]
                       if candidate.is_file()}
            if len(choices) != 1:
                raise ValueError(f'{path}: cannot resolve thin member {member}')
            resolved = choices.pop()
            record['thin_members'][str(resolved.relative_to(root))] = sha(resolved)
    return record


def run(out, label, command, *, env=None, cwd=None):
    command = [str(value) for value in command]
    (out / f'{label}-command.json').write_text(json.dumps(command, indent=2) + '\n')
    print(label, flush=True)
    with (out / f'{label}.log').open('w') as stream:
        result = subprocess.run(command, env=env, cwd=cwd, stdout=stream,
                                stderr=subprocess.STDOUT)
    if result.returncode:
        print((out / f'{label}.log').read_text()[-12000:], file=sys.stderr)
        raise subprocess.CalledProcessError(result.returncode, command)


def sources(root, out):
    inputs = []
    for name, url, expected in PACKAGES:
        archive = root / 'archives' / (name + '.tar.xz')
        archive.parent.mkdir(parents=True, exist_ok=True)
        if not archive.is_file():
            partial = archive.with_suffix('.download')
            urllib.request.urlretrieve(url, partial)
            if sha(partial) != expected:
                raise ValueError(f'{url}: archive hash mismatch')
            partial.replace(archive)
        if sha(archive) != expected:
            raise ValueError(f'{archive}: archive hash mismatch')
        patches = [HERE / 'patches' / (name + '.patch')]
        if name.startswith('mesa-'):
            patches += [SDK / 'gl/patches/native-platform.patch',
                        HERE / 'patches/mesa-26.1.6-asahi-host-tools.patch',
                        HERE / 'patches/mesa-26.1.6-asahi-native.patch',
                        HERE / 'patches/mesa-26.1.6-asahi-host-memory.patch',
                        HERE / 'patches/mesa-26.1.6-asahi-batch.patch',
                        HERE / 'patches/mesa-26.1.6-asahi-lost-device.patch']
        identity = {'name': name, 'url': url, 'sha256': expected,
                    'patches': {str(p.relative_to(SDK)): sha(p) for p in patches}}
        directory = root / 'source' / name
        stamp = directory.with_name(name + '.inputs.json')
        content = directory.with_name(name + '.content.json')
        valid = (stamp.is_file() and json.loads(stamp.read_text()) == identity
                 and content.is_file() and directory.is_dir()
                 and json.loads(content.read_text()) == tree_identity(directory))
        if not valid:
            if directory.exists():
                shutil.rmtree(directory)
            directory.parent.mkdir(parents=True, exist_ok=True)
            with tarfile.open(archive) as packed:
                packed.extractall(directory.parent, filter='data')
            for index, patch in enumerate(patches):
                command = ['patch', '--fuzz=0', '--no-backup-if-mismatch', '-p1',
                           '-i', str(patch)]
                run(out, f'{name}-patch-{index}', command, cwd=directory)
            content.write_text(json.dumps(tree_identity(directory), sort_keys=True) + '\n')
            stamp.write_text(json.dumps(identity, sort_keys=True, indent=2) + '\n')
        inputs.append({**identity, 'prepared_content_sha256': sha(content)})
    return inputs


def configure(out, label, meson, build, source, options, env, cross=None):
    command = [meson, 'setup', build, source, '--buildtype', 'release']
    if cross:
        command += ['--cross-file', cross, '--prefix', '/usr', '--libdir', 'lib']
    if (build / 'meson-private/coredata.dat').is_file():
        command.append('--reconfigure')
    run(out, label, [*command, *['-D' + option for option in options]], env=env)


def invalidate(build, identity):
    stamp = build.with_name(build.name + '.inputs.json')
    if build.exists() and (not stamp.is_file() or json.loads(stamp.read_text()) != identity):
        shutil.rmtree(build)
    stamp.write_text(json.dumps(identity, indent=2, sort_keys=True) + '\n')


def host_environment(root):
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    env['PATH'] = f'{root}/venv/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/bison/bin:' + env['PATH']
    # These are host compiler dependencies. The target environment clears them.
    env['PKG_CONFIG_PATH'] = ':'.join([
        '/opt/homebrew/opt/libclc/share/pkgconfig',
        '/opt/homebrew/opt/spirv-llvm-translator/lib/pkgconfig',
        '/opt/homebrew/opt/spirv-tools/lib/pkgconfig',
        env.get('PKG_CONFIG_PATH', ''),
    ])
    return env


def host_dependencies(env):
    llvm = shutil.which('llvm-config', path=env['PATH'])
    if not llvm:
        raise ValueError('host LLVM development tools are required for mesa_clc')
    version = subprocess.check_output([llvm, '--version'], text=True).strip()
    if version != '20.1.8':
        raise ValueError('the qualified host shader-tool cohort requires LLVM 20.1.8')
    libdir = Path(subprocess.check_output([llvm, '--libdir'], text=True).strip())
    files = [Path(llvm), libdir / 'libLLVM.dylib', libdir / 'libclang-cpp.dylib']
    packages = {}
    for name, expected in HOST_PACKAGES.items():
        version = subprocess.check_output(['pkg-config', '--modversion', name], env=env,
                                          text=True).strip()
        if version != expected:
            raise ValueError(f'{name}: expected qualified host version {expected}, found {version}')
        packages[name] = version
        variable = 'libexecdir' if name == 'libclc' else 'libdir'
        directory = Path(subprocess.check_output(['pkg-config', '--variable=' + variable, name],
                                                env=env, text=True).strip())
        files.extend(directory.glob('*.spv' if name == 'libclc' else '*.dylib'))
    return {'llvm_version': '20.1.8', 'packages': packages,
            'files': {str(path.resolve()): sha(path) for path in files}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True, help='New persistent evidence directory')
    parser.add_argument('--runtime-archive', type=Path,
                        help='Existing AArch64 native C runtime; never builds or prepares the SDK')
    parser.add_argument('--host-tools-only', action='store_true')
    parser.add_argument('--arch', choices=['aarch64', 'x86_64', 'riscv64'], default='aarch64',
                        help='Honeykrisp and its shader tools are AArch64 only; other architectures get the base')
    parser.add_argument('--jobs', type=int, default=4)
    args = parser.parse_args()
    root, out = args.build_root.resolve(), args.out.resolve()
    if args.jobs < 1 or 'target' not in root.parts or 'target' in out.parts:
        parser.error('use positive jobs, a disposable target build root, and persistent evidence outside target')
    if not args.host_tools_only and (args.runtime_archive is None or not args.runtime_archive.is_file()):
        parser.error('target builds require --runtime-archive from a completed native SDK build')
    out.mkdir(parents=True, exist_ok=False)
    root.mkdir(parents=True, exist_ok=True)
    if args.host_tools_only and args.arch != 'aarch64':
        parser.error('the host shader tools are for Honeykrisp, on AArch64')
    asahi = args.arch == 'aarch64'
    record = {'mode': 'host-tools' if args.host_tools_only else 'target', 'arch': args.arch,
              'build_root': str(root),
              'hardware_operations': 0, 'sdk_preparation': False}
    try:
        record['sources'] = sources(root, out)
        venv = root / 'venv'
        if not (venv / 'bin/python').is_file():
            run(out, 'host-venv', [sys.executable, '-m', 'venv', venv])
        run(out, 'host-packages', [venv / 'bin/pip', 'install', *PYTHON_PACKAGES])
        meson = venv / 'bin/meson'
        env = host_environment(root)
        host = root / 'host-build'
        bins = root / 'host-tools/bin'
        bins.mkdir(parents=True, exist_ok=True)
        record['host_tools'] = {}
        record['host_dependencies'] = {'files': {}}
        if asahi:
            options = [*BASE_OPTIONS, 'vulkan-drivers=[]', 'tools=asahi',
                       'mesa-clc=enabled', 'precomp-compiler=enabled',
                       'llvm=enabled', 'shared-llvm=enabled', 'static-libclc=all']
            host_identity = {'source': record['sources'][0], 'options': options,
                             'dependencies': host_dependencies(env)}
            record['host_dependencies'] = host_identity['dependencies']
            invalidate(host, host_identity)
            configure(out, 'host-configure', meson, host, root / 'source/mesa-26.1.6', options, env)
            targets = ['src/compiler/clc/mesa_clc', 'src/compiler/spirv/vtn_bindgen2',
                       'src/asahi/clc/asahi_clc']
            run(out, 'host-build', ['ninja', '-j', args.jobs, '-C', host, *targets], env=env)
            for target in targets:
                path = host / target
                link = bins / path.name
                link.unlink(missing_ok=True)
                link.symlink_to(path)
                record['host_tools'][path.name] = {'sha256': sha(path), 'path': str(path)}
        if args.host_tools_only:
            return

        runtime = args.runtime_archive.resolve()
        record['runtime_archive'] = str(runtime)
        record['runtime_archive_sha256'] = sha(runtime)
        # Homebrew's LLVM 20 on the Mac; elsewhere the pinned Rust llvm-tools or the host's llvm-objcopy.
        homebrew = Path('/opt/homebrew/opt/llvm@20/bin/llvm-objcopy')
        objcopy = objcopy_tool(homebrew if homebrew.is_file() else None)
        mapping = SDK / 'native-gpu/symbols.map'
        read_map(mapping)
        compiler = HERE / 'compiler.py'
        command = [str(compiler), f'--dross-arch={args.arch}',
                   '--dross-runtime-archive=' + str(runtime),
                   '--dross-gpu-namespace=' + str(mapping),
                   '--dross-gpu-objcopy=' + str(objcopy)]
        compiler_identity = {'compiler_sha256': sha(compiler),
                             'namespace_sha256': sha(HERE / 'gpu_namespace.py'),
                             'map_sha256': sha(mapping), 'objcopy_sha256': sha(objcopy),
                             'runtime_sha256': sha(runtime),
                             'headers': {str(path.relative_to(SDK)): sha(path)
                                         for path in sorted((SDK / 'c-runtime/include').rglob('*'))
                                         if path.is_file()}}
        cross = root / 'cross.ini'
        cross.write_text(f'''[binaries]
c = {command!r}
cpp = {[*command, '--cxx']!r}
ar = ['{shutil.which('zig')}', 'ar']
strip = ['{objcopy}']
pkg-config = ['pkg-config']
[host_machine]
system = 'dross'
cpu_family = '{args.arch}'
cpu = '{args.arch}'
endian = 'little'
[properties]
needs_exe_wrapper = true
[built-in options]
c_args = ['-D_GNU_SOURCE', '-fno-lto']
cpp_args = ['-D_GNU_SOURCE', '-fno-lto', '-fno-exceptions', '-fno-rtti']
default_library = 'static'
''')
        compiler_identity['cross_file_sha256'] = sha(cross)
        env.update(PKG_CONFIG_PATH='', PKG_CONFIG_LIBDIR=str(root / 'stage/usr/lib/pkgconfig'),
                   PKG_CONFIG_SYSROOT_DIR=str(root / 'stage'))
        env['PATH'] = str(bins) + ':' + env['PATH']
        drm_options = [f'{driver}=disabled' for driver in [
            'intel', 'radeon', 'amdgpu', 'nouveau', 'vmwgfx', 'omap', 'exynos',
            'freedreno', 'tegra', 'vc4', 'etnaviv', 'cairo-tests', 'man-pages', 'valgrind']]
        drm_options += ['freedreno-kgsl=false', 'install-test-programs=false',
                        'udev=false', 'tests=false', 'b_lto=false']
        drm = root / 'build-drm'
        invalidate(drm, {**compiler_identity, 'source': record['sources'][1], 'options': drm_options})
        configure(out, 'drm-configure', meson, drm, root / 'source/libdrm-2.4.131', drm_options, env, cross)
        run(out, 'drm-build', ['ninja', '-j', args.jobs, '-C', drm], env=env)
        run(out, 'drm-install', [meson, 'install', '-C', drm, '--destdir', root / 'stage'], env=env)
        cxx = root / 'cxx'
        # Honeykrisp goes into a driver module, so its C++ runtime is position-independent.
        run(out, 'cxx-build', [sys.executable, HERE / 'build-cxx.py', '--arch', args.arch, '--pic', '--out-dir', cxx],
            env=env)
        record['drm_libraries'] = {str(path.relative_to(root)): archive_identity(path, root)
                                   for path in sorted((root / 'stage/usr/lib').glob('*.a'))}
        record['cxx_archive'] = archive_identity(cxx / 'libnativecxx.a', root)
        if not asahi:
            # The base for mesa/zink/build.py: no Vulkan driver of its own here (the program's module has it).
            record['libraries'] = {}
            record['unprefixed_gpu_os_symbols'] = []
            return
        options = [*BASE_OPTIONS, 'vulkan-drivers=asahi', 'tools=[]', 'llvm=disabled',
                   'mesa-clc=system', 'precomp-compiler=system']
        build_identity = {**compiler_identity, 'source': record['sources'][0],
                          'host_tools': record['host_tools'], 'options': options.copy(),
                          'cxx_sha256': sha(cxx / 'libnativecxx.a')}
        identity = hashlib.sha256(json.dumps(build_identity, sort_keys=True).encode()).hexdigest()
        options.append('c_args=' + json.dumps(['-D_GNU_SOURCE', '-fno-lto',
                                             '-DHK_NATIVE_BUILD_ID="' + identity + '"']))
        build = root / 'build-asahi'
        invalidate(build, build_identity)
        configure(out, 'asahi-configure', meson, build, root / 'source/mesa-26.1.6', options, env, cross)
        graph = subprocess.check_output(['ninja', '-C', str(build), '-t', 'targets', 'all'], text=True)
        targets = []
        for line in graph.splitlines():
            target, _, rule = line.partition(': ')
            if (rule in ['STATIC_LINKER', 'STATIC_LINKER_RSP'] and target.endswith('.a')
                    and not target.endswith('_standalone.a')
                    and target.startswith(('src/c11/', 'src/util/', 'src/compiler/',
                                           'src/asahi/', 'src/poly/', 'src/vulkan/', 'src/virtio/'))):
                targets.append(target)
        if 'src/asahi/vulkan/libhk.a' not in targets:
            raise ValueError('configured graph lacks the native Honeykrisp archive')
        run(out, 'asahi-build', ['ninja', '-j', args.jobs, '-C', build, *targets], env=env)
        record['native_build_identity'] = identity
        record['libraries'] = {target: archive_identity(build / target, root)
                               for target in targets}
        nm = objcopy.with_name('llvm-nm')
        symbols = subprocess.check_output([str(nm), '--format=posix',
                                           *[str(build / target) for target in targets]], text=True)
        (out / 'archive-symbols.txt').write_text(symbols)
        old_names = {pair[0] for pair in read_map(mapping)}
        leaks = sorted({line.split()[0] for line in symbols.splitlines()
                        if len(line.split()) > 1 and line.split()[0] in old_names})
        if leaks:
            raise ValueError('unprefixed GPU OS symbols remain: ' + ', '.join(leaks))
        record['unprefixed_gpu_os_symbols'] = leaks
    finally:
        (out / 'build.json').write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')


if __name__ == '__main__':
    main()
