#!/usr/bin/env python3
"""Prepare a coherent native GL/Zink archive closure: with Honeykrisp on AArch64, and on every architecture
for programs whose Vulkan driver is the platform's module.

Only the dedicated target prefix is writable. Qualified Mesa inputs, shader
tools, libdrm/C++ archives and SDK remain read-only; this never prepares an SDK.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
MESA_TOOLS = HERE.parent
SDK = HERE.parents[1]
REPO = HERE.parents[3]
sys.path.insert(0, str(MESA_TOOLS))
from gpu_namespace import is_public_gl_name
spec = importlib.util.spec_from_file_location('qualified_asahi_tools', MESA_TOOLS / 'build-asahi.py')
tools = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tools)


def json_sha(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def prepare_source(root, qualified, original, out):
    mesa = next(p for p in original['sources'] if p['name'] == 'mesa-26.1.6')
    archive = qualified / 'archives/mesa-26.1.6.tar.xz'
    if tools.sha(archive) != mesa['sha256']:
        raise ValueError('changed pinned Mesa source archive')
    order = ['mesa/patches/mesa-26.1.6.patch', 'gl/patches/native-platform.patch',
             'mesa/patches/mesa-26.1.6-asahi-host-tools.patch',
             'mesa/patches/mesa-26.1.6-asahi-native.patch',
             'mesa/patches/mesa-26.1.6-asahi-host-memory.patch',
             'mesa/patches/mesa-26.1.6-asahi-batch.patch',
             'mesa/patches/mesa-26.1.6-asahi-lost-device.patch']
    patches = [SDK / p for p in order]
    for name, path in zip(order, patches):
        if tools.sha(path) != mesa['patches'][name]:
            raise ValueError('changed qualified base patch: ' + name)
    extra = sorted((HERE / 'patches').glob('*.patch'))
    identity = {'archive_sha256': tools.sha(archive), 'qualified_source': mesa,
                'patches': {str(p.relative_to(SDK)): tools.sha(p) for p in patches + extra}}
    directory = root / 'source/mesa-26.1.6'
    stamp, content = root / 'mesa-inputs.json', root / 'mesa-content.json'
    valid = (stamp.is_file() and json.loads(stamp.read_text()) == identity and directory.is_dir()
             and content.is_file() and json.loads(content.read_text()) == tools.tree_identity(directory))
    if not valid:
        if directory.exists():
            shutil.rmtree(directory)
        directory.parent.mkdir(parents=True, exist_ok=True)
        with tarfile.open(archive) as packed:
            packed.extractall(directory.parent, filter='data')
        for index, patch in enumerate(patches + extra):
            tools.run(out, f'mesa-patch-{index}', ['patch', '--fuzz=0', '--no-backup-if-mismatch',
                      '-p1', '-i', patch], cwd=directory)
        stamp.write_text(json.dumps(identity, indent=2, sort_keys=True) + '\n')
        content.write_text(json.dumps(tools.tree_identity(directory), sort_keys=True) + '\n')
    identity['prepared_content_sha256'] = tools.sha(content)
    return directory, identity


def prepare_frontend(root, out):
    imports = json.loads((HERE / 'imports.json').read_text())
    identity = {'imports': imports, 'patch_sha256': tools.sha(HERE / 'frontend-honeykrisp.patch')}
    directory = root / 'frontend-source'
    stamp, content = root / 'frontend-inputs.json', root / 'frontend-content.json'
    valid = (stamp.is_file() and json.loads(stamp.read_text()) == identity and content.is_file()
             and directory.is_dir() and json.loads(content.read_text()) == tools.tree_identity(directory))
    if not valid:
        if directory.exists():
            shutil.rmtree(directory)
        directory.mkdir(parents=True)
        for target, path in imports['frontend_files'].items():
            data = (HERE / 'frontend' / target).read_bytes()
            if hashlib.sha256(data).hexdigest() != imports['inputs'][path]['sha256']:
                raise ValueError('changed committed frontend input: ' + path)
            destination = directory / target
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(data)
        tools.run(out, 'frontend-patch', ['patch', '--fuzz=0', '--no-backup-if-mismatch',
                  '-p1', '-i', HERE / 'frontend-honeykrisp.patch'], cwd=directory)
        stamp.write_text(json.dumps(identity, sort_keys=True, indent=2) + '\n')
        content.write_text(json.dumps(tools.tree_identity(directory), sort_keys=True) + '\n')
    identity['prepared_content_sha256'] = tools.sha(content)
    return directory, identity


def frontend_command(build, source, frontend):
    entry = next(e for e in json.loads((build / 'compile_commands.json').read_text())
                 if e['file'].endswith('/st_manager.c'))
    arguments = entry.get('arguments') or shlex.split(entry['command'])
    command, skip = [], False
    for value in arguments:
        if skip:
            skip = False
            continue
        if value in ['-o', '-MF', '-MQ', '-MT']:
            skip = True
        elif value not in ['-c', '-MD', '-MMD'] and not value.endswith('/st_manager.c'):
            command.append(value)
    command += ['-I' + str(frontend / 'include'), '-I' + str(frontend),
                '-I' + str(source / 'src/gallium/drivers'),
                '-I' + str(source / 'src/gallium/winsys/sw'),
                '-I' + str(SDK / 'native-agx/include'), '-DDROSS_GL_ZINK_HONEYKRISP_ENABLED=1']
    return command, entry['directory']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mesa-root', required=True, type=Path)
    parser.add_argument('--mesa-record', required=True, type=Path)
    parser.add_argument('--build-root', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--jobs', type=int, default=4)
    parser.add_argument('--arch', choices=['aarch64', 'x86_64', 'riscv64'], default='aarch64')
    args = parser.parse_args()
    asahi = args.arch == 'aarch64'
    root, qualified, out = args.build_root.resolve(), args.mesa_root.resolve(), args.out.resolve()
    allowed = [(REPO / 'target/apple-m2/native-zink').resolve(), (REPO / 'target/native-zink').resolve()]
    if not any(root.is_relative_to(a) for a in allowed) or root.is_relative_to(qualified) or 'target' in out.parts or args.jobs < 1:
        parser.error('use a dedicated target/native-zink (or target/apple-m2/native-zink) prefix and persistent new evidence')
    out.mkdir(parents=True, exist_ok=False)
    root.mkdir(parents=True, exist_ok=True)
    original = json.loads(args.mesa_record.read_text())
    if original.get('arch', 'aarch64') != args.arch:
        raise ValueError('the Mesa base was built for ' + original.get('arch', 'aarch64'))
    # Check the active inputs without configuring/building/installing in them.
    runtime = Path(original['runtime_archive'])
    if tools.sha(runtime) != original['runtime_archive_sha256']:
        raise ValueError('qualified native runtime changed')
    for path, expected in original['drm_libraries'].items():
        if tools.archive_identity(qualified / path, qualified) != expected:
            raise ValueError('qualified libdrm changed')
    if tools.archive_identity(qualified / 'cxx/libnativecxx.a', qualified) != original['cxx_archive']:
        raise ValueError('qualified C++ archive changed')
    for name, value in original['host_tools'].items():
        if tools.sha(Path(value['path'])) != value['sha256']:
            raise ValueError('qualified shader tool changed: ' + name)
    for path, sha in original['host_dependencies']['files'].items():
        if tools.sha(Path(path)) != sha:
            raise ValueError('qualified host shader-tool dependency changed: ' + path)
    record = {'hardware_operations': 0, 'sdk_preparation': False, 'complete': False, 'arch': args.arch,
              'build_root': str(root), 'qualified_root': str(qualified),
              'qualified_record_sha256': tools.sha(args.mesa_record),
              'runtime_archive_sha256': tools.sha(runtime), 'drm_libraries': original['drm_libraries'],
              'cxx_archive': original['cxx_archive'], 'host_tools': original['host_tools'],
              'host_dependencies': original['host_dependencies'], 'build_tool_sha256': tools.sha(Path(__file__))}
    try:
        source, record['mesa'] = prepare_source(root, qualified, original, out)
        frontend, record['frontend'] = prepare_frontend(root, out)
        env = tools.host_environment(qualified)
        record['host_generators'] = {}
        for name, command in [('meson', [qualified / 'venv/bin/meson', '--version']),
                              ('bison', ['bison', '--version']), ('flex', ['flex', '--version'])]:
            path = Path(shutil.which(str(command[0]), path=env['PATH'])).resolve()
            version = subprocess.check_output([str(p) for p in command], env=env, text=True).splitlines()[0]
            record['host_generators'][name] = {'path': str(path), 'sha256': tools.sha(path), 'version': version}
        if record['host_generators']['meson']['version'] != '1.8.5':
            raise ValueError('the qualified closure requires Meson 1.8.5')
        env['ZIG_GLOBAL_CACHE_DIR'] = str(root / 'zig-cache')
        env['ZIG_LOCAL_CACHE_DIR'] = str(root / 'zig-local-cache')
        bins = root / 'bin'
        bins.mkdir(exist_ok=True)
        for name, value in original['host_tools'].items():
            link = bins / name
            if not link.is_symlink() or link.resolve() != Path(value['path']).resolve():
                link.unlink(missing_ok=True)
                link.symlink_to(value['path'])
        env['PATH'] = str(bins) + ':' + env['PATH']
        env.update(PKG_CONFIG_PATH='', PKG_CONFIG_LIBDIR=str(qualified / 'stage/usr/lib/pkgconfig'),
                   PKG_CONFIG_SYSROOT_DIR=str(qualified / 'stage'))
        compiler = MESA_TOOLS / 'compiler.py'
        mapping = SDK / 'native-gpu/symbols.map'
        objcopy = tools.build_objcopy()
        command = [str(compiler), f'--dross-arch={args.arch}', '--dross-runtime-archive=' + str(runtime),
                   '--dross-gpu-namespace=' + str(mapping), '--dross-gpu-objcopy=' + str(objcopy)]
        compiler_identity = {'compiler_sha256': tools.sha(compiler),
                             'namespace_sha256': tools.sha(MESA_TOOLS / 'gpu_namespace.py'),
                             'map_sha256': tools.sha(mapping), 'objcopy_sha256': tools.sha(objcopy),
                             'zig': subprocess.check_output(['zig', 'version'], text=True).strip(),
                             'headers': {str(p.relative_to(SDK)): tools.sha(p)
                                         for p in sorted((SDK / 'c-runtime/include').rglob('*')) if p.is_file()}}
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
        compiler_identity['cross_sha256'] = tools.sha(cross)
        options = ['b_ndebug=true', 'b_lto=false', 'llvm=disabled', 'gallium-drivers=softpipe,zink',
                   'vulkan-drivers=' + ('asahi' if asahi else '[]'), 'platforms=[]', 'egl=disabled', 'gbm=disabled', 'glx=disabled',
                   'opengl=true', 'gles1=disabled', 'gles2=enabled', 'shared-glapi=disabled',
                   'xmlconfig=disabled', 'zstd=disabled', 'zlib=disabled', 'expat=disabled',
                   'valgrind=disabled', 'libunwind=disabled', 'lmsensors=disabled', 'build-tests=false',
                   'video-codecs=[]', 'tools=[]', 'shader-cache=disabled', 'gallium-va=disabled',
                   'vulkan-layers=[]', *(['mesa-clc=system', 'precomp-compiler=system'] if asahi else [])]
        identity = {**compiler_identity, 'mesa': record['mesa'], 'frontend': record['frontend'],
                    'host_tools': record['host_tools'], 'options': options,
                    'cxx_archive': record['cxx_archive'], 'runtime_sha256': tools.sha(runtime)}
        build_id = json_sha(identity)
        options = [*options, 'c_args=' + json.dumps(['-D_GNU_SOURCE', '-fno-lto',
                                                   '-DHK_NATIVE_BUILD_ID="' + build_id + '"'])]
        record.update(native_build_identity=build_id, compiler=compiler_identity, options=options)
        build = root / 'build'
        tools.invalidate(build, identity)
        tools.configure(out, 'configure', qualified / 'venv/bin/meson', build, source, options, env, cross)
        graph = subprocess.check_output(['ninja', '-C', str(build), '-t', 'targets', 'all'], text=True)
        gallium = {'libgallium.a', 'libsoftpipe.a', 'libws_null.a', 'libzink.a',
                   'libzinkwinsys.a', 'libnir_to_spirv.a'}
        targets = []
        for line in graph.splitlines():
            target, _, rule = line.partition(': ')
            if (rule in ['STATIC_LINKER', 'STATIC_LINKER_RSP'] and target.endswith('.a')
                and not target.endswith('_standalone.a') and Path(target).name != 'libglsl_util.a'
                and (target.startswith(('src/c11/', 'src/util/', 'src/compiler/', 'src/mesa/',
                                        'src/asahi/', 'src/poly/', 'src/vulkan/', 'src/virtio/'))
                     or Path(target).name in gallium)):
                targets.append(target)
        if not {'libmesa.a', 'libzink.a', 'libsoftpipe.a', *(['libhk.a'] if asahi else [])} <= {Path(t).name for t in targets}:
            raise ValueError('configured graph lacks real GL/Zink/Honeykrisp closure')
        record['targets'] = targets
        tools.run(out, 'mesa-build', ['ninja', '-j', args.jobs, '-C', build, *targets], env=env)
        invocation, cwd = frontend_command(build, source, frontend)
        generated = root / 'frontend'
        generated.mkdir(exist_ok=True)
        objects = []
        for name in ['context.c', 'zink-honeykrisp.c']:
            obj = generated / Path(name).with_suffix('.o')
            tools.run(out, 'frontend-' + Path(name).stem,
                      [*invocation, '-c', frontend / name, '-o', obj], env=env, cwd=cwd)
            objects.append(obj)
        library = generated / 'libdross_gl_frontend.a'
        library.unlink(missing_ok=True)
        tools.run(out, 'frontend-archive', ['zig', 'ar', 'crs', library, *objects], env=env)
        if asahi:
            # The AGX check program's carrier (test.py).
            tools.run(out, 'carrier-compile', [*invocation, '-c', HERE / 'carrier.c',
                      '-o', generated / 'carrier.o'], env=env, cwd=cwd)
        record['libraries'] = {t: tools.archive_identity(build / t, root) for t in targets}
        record['frontend_archive'] = tools.archive_identity(library, root)
        if asahi:
            record['carrier_object_sha256'] = tools.sha(generated / 'carrier.o')
        record['compile_commands_sha256'] = tools.sha(build / 'compile_commands.json')
        nm = objcopy.with_name('llvm-nm')
        symbols = subprocess.check_output([str(nm), '--format=posix',
            *[str(build / t) for t in targets], str(library)], text=True)
        (out / 'archive-symbols.txt').write_text(symbols)
        old_names = {p[0] for p in tools.read_map(mapping)}
        leaks = sorted({line.split()[0] for line in symbols.splitlines()
                        if len(line.split()) > 1 and line.split()[0] in old_names})
        if leaks:
            raise ValueError('unprefixed GPU OS symbols remain: ' + ', '.join(leaks))
        record['unprefixed_gpu_os_symbols'] = leaks
        gl_leaks = sorted({line.split()[0] for line in symbols.splitlines()
                           if len(line.split()) > 1
                           and line.split()[1] in ('T', 'D', 'B', 'R', 'S', 'C', 'W', 'V', 'U', 'I', 'w', 'v')
                           and is_public_gl_name(line.split()[0])})
        if gl_leaks:
            raise ValueError('unprefixed public GL symbols remain: ' + ', '.join(gl_leaks))
        record['unprefixed_public_gl_symbols'] = gl_leaks
        record['complete'] = True
    finally:
        (out / 'build.json').write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')


if __name__ == '__main__':
    main()
