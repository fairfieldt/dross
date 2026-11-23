#!/usr/bin/env python3
"""Build the Servo browser for one architecture, on that architecture's native GL provider (mesa/zink/build.py).

The browser is one program per CPU architecture; it renders on whatever Vulkan driver module its platform grants,
or on the CPU. It lands at desktop/browser/target/ARCH/oscar-browser-window, where the image builders take it.
DROSS_HONEYKRISP_ROOT and DROSS_HONEYKRISP_RECORD name the GL provider's build root and record."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shlex
import subprocess
import shutil
import sys
import time
import tomllib
from native_sources import COMPONENTS, prepare_components, source_locks, validate_lock, fetch_dependencies, host_libclang, host_elf_tools, validate_dependency_fetch
from prepare import HERE, OUT, PIN, sha256
sys.dont_write_bytecode = True
REPO = HERE.parents[2]
SDK = REPO/'dross/toolchain'
def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value
def bindgen_flags(arch, ziglib, clang_lib):
    # Matches the native compiler's actual type/header ABI, as established by
    # the independent JSAPI parse/check gate. No host include search is allowed.
    # The compiler's own headers: Zig's on AArch64, where the JSAPI gate was run. Elsewhere they must be the parsing
    # libclang's: Zig 0.14's x86 intrinsic headers are LLVM 19's and call MMX builtins LLVM 20 removed.
    builtin = ziglib / 'include'
    if arch != 'aarch64':
        found = list((clang_lib / 'clang').glob('*/include'))
        if not found:
            # Debian's libclang lives in the multiarch library directory; its headers are in clang's resource dir.
            found = [Path(subprocess.check_output(['clang', '-print-resource-dir'], text=True).strip()) / 'include']
        builtin, = found
    flags = [f'--target={arch}-unknown-none-elf', '-nostdinc', '-nostdinc++',
             '-isystem', str(ziglib / 'libcxx/include'),
             '-isystem', str(ziglib / 'libcxxabi/include'),
             '-isystem', str(builtin),
             '-isystem', str(ziglib / f'libc/include/{arch}-linux-musl'),
             '-isystem', str(ziglib / 'libc/include/generic-musl'),
             '-I' + str(SDK / 'c-runtime/include'),
             '-include', str(SDK / 'c-runtime/include/pthread.h'),
             '-fhosted', '-femulated-tls', '-fno-builtin',
             '-D_LIBCPP_HAS_THREAD_API_PTHREAD', '-U__linux__', '-U__linux', '-Ulinux',
             '-U__gnu_linux__', '-D__dross__', '-D__unix__=1', '-D__unix=1', '-Dunix=1',
             '-D_GNU_SOURCE=1']
    flags += ['-D' + flag for flag in [
        '_LIBCPP_HAS_MUSL_LIBC', '_LIBCPP_DISABLE_VISIBILITY_ANNOTATIONS',
        '_LIBCPP_HAS_NO_VENDOR_AVAILABILITY_ANNOTATIONS', '_LIBCXXABI_DISABLE_VISIBILITY_ANNOTATIONS',
        '_LIBCPP_PSTL_BACKEND_SERIAL', '_LIBCPP_ABI_VERSION=1', '_LIBCPP_ABI_NAMESPACE=__1',
        '_LIBCPP_HARDENING_MODE=_LIBCPP_HARDENING_MODE_NONE']]
    return flags


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--bin', choices=['oscar-browser-native', 'oscar-browser-window'], default='oscar-browser-native')
    parser.add_argument('--arch', choices=['aarch64', 'x86_64', 'riscv64'], default='aarch64')
    parser.add_argument('--runtime-only', action='store_true',
                        help="build only the architecture's C runtime archive, which the Mesa builds take")
    args = parser.parse_args()
    arch = args.arch
    triple = f'{arch}-unknown-dross'
    cargo_triple = triple.replace('-', '_')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, RUSTUP_TOOLCHAIN=PIN['rust_version'], CARGO_BUILD_JOBS='6')
    for key in [] if args.runtime_only else ['DROSS_HONEYKRISP_ROOT', 'DROSS_HONEYKRISP_RECORD']:
        path = Path(env[key]).resolve(strict=True)
        if not path.is_relative_to(REPO):
            raise ValueError('copy qualified provider inputs into this owned tree: '+key)
    env.pop('DROSS_MOZJS_PROBE', None)
    env.pop('PKG_CONFIG_PATH', None)
    sdk = module('m2_sdk', SDK/'prepare.py')
    library = sdk.prepare()
    # Configure link tests need the real C runtime even in a freshly recreated
    # owned cache. Build and pin it before any SpiderMonkey configure invocation.
    target = sdk.OUT/f'{triple}.json'
    runtime_env = dict(env, RUSTC_BOOTSTRAP='1',
        __CARGO_TESTS_ONLY_SRC_ROOT=str(library),
        CARGO_TARGET_DIR=str(sdk.OUT/'build'),
        RUSTFLAGS='-C link-arg=-T'+str(REPO/'dross/user/user.ld')+' '+sdk.overlay_rustflags())
    runtime_out = out/'configure-runtime'
    runtime_out.mkdir()
    runtime_fetch = fetch_dependencies(SDK/'c-runtime/Cargo.toml',
        SDK/'c-runtime/Cargo.lock', target, runtime_env, runtime_out, 600)
    runtime_env.update(runtime_fetch.get('environment', {}))
    runtime_command = ['cargo', 'build', '--locked', '--offline', '--release',
        '--manifest-path', str(SDK/'c-runtime/Cargo.toml'), '--target', str(target),
        '-Zjson-target-spec', '-Zbuild-std=std,panic_abort',
        '-Zbuild-std-features=compiler-builtins-mem']
    with (runtime_out/'build.log').open('w') as log:
        subprocess.run(runtime_command, cwd=REPO, env=runtime_env,
            stdout=log, stderr=subprocess.STDOUT, check=True)
    validate_dependency_fetch(runtime_fetch)
    configure_runtime = sdk.OUT/f'build/{triple}/release/libdross_c_runtime.a'
    (runtime_out/'build.json').write_text(json.dumps({'command':runtime_command,
        'cwd':str(REPO), 'environment':{key:runtime_env[key] for key in runtime_env
            if key.startswith(('CARGO_', 'RUST', '__CARGO'))},
        'archive':str(configure_runtime), 'sha256':sha256(configure_runtime),
        'lock_sha256':sha256(SDK/'c-runtime/Cargo.lock')}, indent=2)+'\n')
    if args.runtime_only:
        print(configure_runtime)
        return 0
    if json.loads(Path(env['DROSS_HONEYKRISP_RECORD']).read_text()).get('arch', 'aarch64') != arch:
        raise ValueError('DROSS_HONEYKRISP_RECORD is a GL provider for another architecture')
    builder = module('m2_native_builder', HERE/'tools/build-native.py')
    archive = SDK/f'target/native-mozjs/{arch}/cxx/libnativecxx.a'
    with source_locks(COMPONENTS):
        sources = prepare_components(COMPONENTS, out/'sources')
        with (out/'cxx.log').open('w') as log:
            subprocess.run(['python3', str(SDK/'mesa/build-cxx.py'), '--arch', arch,
                            '--out-dir', str(archive.parent)], cwd=REPO, env=env,
                           stdout=log, stderr=subprocess.STDOUT, check=True)
        tools = builder.wrappers(arch, archive)
        (tools/'empty-pkg-config').mkdir(exist_ok=True)
        zig = json.loads(subprocess.check_output(['zig', 'env'], text=True))
        clang = host_libclang(env)
        flags = bindgen_flags(arch, Path(zig['lib_dir']).resolve(), Path(clang['directory']))
        response = tools/'m2-bindgen-flags.args'
        response.write_bytes('\0'.join(flags).encode())
        elf_tools = host_elf_tools(env, clang)
        env.update({key:value['path'] for key,value in elf_tools.items()})
        env.update(RUSTC_BOOTSTRAP='1', __CARGO_TESTS_ONLY_SRC_ROOT=str(library),
                   CARGO_TARGET_DIR=str(OUT/('m2-build' if arch == 'aarch64' else f'{arch}-build')), UV_PROJECT_ENVIRONMENT=str(OUT/'native-python'),
                   RUSTFLAGS='-C link-arg=-T'+str(REPO/'dross/user/user.ld')+' '+sdk.overlay_rustflags(),
                   MOZJS_FROM_SOURCE='1', LIBCLANG_PATH=clang['directory'],
                   DROSS_NATIVE_CXX_ARCHIVE=str(archive), DROSS_NATIVE_BINDGEN_FLAGS=str(response),
                   HOST_CC='clang', HOST_CXX='clang++', HOST_AR='ar',
                   CFLAGS='-O2', CXXFLAGS='-O2 -fno-exceptions -fno-rtti',
                   AWS_LC_SYS_USE_SYSTEM='0', AWS_LC_SYS_STATIC='1',
                   LIBZ_SYS_STATIC='1', ZLIB_NO_PKG_CONFIG='1', PKG_CONFIG_ALLOW_CROSS='1',
                   PKG_CONFIG_LIBDIR=str(tools/'empty-pkg-config'))
        for key,name in [('CC','cc'), ('CXX','cxx'), ('AR','ar')]:
            env[f'{key}_{cargo_triple}'] = str(tools/name)
        env[f'CPP_{cargo_triple}'] = shlex.quote(str(tools/'cc'))+' -E'
        env[f'RANLIB_{cargo_triple}'] = str(SDK/'c-runtime/ranlib')
        env[f'CXXSTDLIB_{cargo_triple}'] = ''
        source = OUT/'native-servo'
        target = sdk.OUT/f'{triple}.json'
        lock = validate_lock(source/'Cargo.lock')
        fetch = fetch_dependencies(source/'ports/oscar/Cargo.toml', source/'Cargo.lock', target,
                                   env, out, 1800)
        env.update(fetch.get('environment', {}))
        env['CARGO_NET_OFFLINE'] = 'true'
        configuration = {'arch':arch, 'source':{name:{key:record[key] for key in ['identity', 'state_sha256']} for name,record in sources.items()}, 'lock':lock, 'cxx':sha256(archive),
                         'provider_record':sha256(Path(env['DROSS_HONEYKRISP_RECORD'])),
                         'configure_runtime_archive':sha256(configure_runtime)}
        import hashlib
        env['DROSS_NATIVE_BUILD_ID'] = hashlib.sha256(json.dumps(configuration, sort_keys=True).encode()).hexdigest()
        command = ['cargo', 'build', '--locked', '--offline', '--release',
                   '--message-format=json-render-diagnostics', '--manifest-path',
                   str(source/'ports/oscar/Cargo.toml'), '--bin', args.bin,
                   '--target', str(target), '-Zjson-target-spec', '-Zbuild-std=std,panic_abort',
                   '-Zbuild-std-features=compiler-builtins-mem']
        paths = ['.cargo', 'dross/abi', 'dross/user/rt', 'dross/user/user.ld',
                 'dross/toolchain', 'dross/protocol', 'dross/desktop/browser/tools',
                 'dross/desktop/browser/engine', 'dross/desktop/browser/UPSTREAM.json', 'dross/desktop/browser/shell',
                 'dross/desktop/core', 'dross/desktop/native', 'dross/desktop/text',
                 'dross/desktop/intl', 'dross/desktop/ui', 'dross/desktop/msgc',
                 'dross/desktop/supervisor']
        names = subprocess.check_output(['git', 'ls-files', '--cached', '--others',
                                        '--exclude-standard', '--', *paths], cwd=REPO, text=True).splitlines()
        source_files = {name:sha256(REPO/name) for name in sorted(set(names))
                        if (REPO/name).is_file() and 'target' not in Path(name).parts}
        configuration['owned_source_sha256'] = hashlib.sha256(json.dumps(source_files, sort_keys=True).encode()).hexdigest()
        env['DROSS_NATIVE_BUILD_ID'] = hashlib.sha256(json.dumps(configuration, sort_keys=True).encode()).hexdigest()
        env['DROSS_BROWSER_SOURCE'] = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip()
        record = {'source_files':source_files, 'head':subprocess.check_output(
                  ['git','rev-parse','HEAD'], cwd=REPO, text=True).strip(),
                  'command':command, 'cwd':str(REPO), 'configuration':configuration,
                  'environment':{key:env[key] for key in env if key.startswith(('DROSS_','CARGO_','RUST','MOZJS','LIBCLANG','__CARGO'))},
                  'hardware_operations':0, 'probe_observer':False}
        (out/'build.json').write_text(json.dumps(record, indent=2)+'\n')
        started = time.monotonic()
        with (out/'build.log').open('w') as log:
            record['returncode'] = subprocess.run(command, cwd=REPO, env=env, stdout=log,
                                                  stderr=subprocess.STDOUT).returncode
        record['seconds'] = time.monotonic()-started
        record['source_unchanged'] = all(sha256(REPO/name) == digest
                                          for name,digest in source_files.items())
        if not record['source_unchanged']:
            record['returncode'] = 1
            record['error'] = 'owned source inputs changed during build'
        validate_dependency_fetch(fetch)
        assert lock == validate_lock(source/'Cargo.lock')
        definitions = tomllib.loads((source/'components/servo/Cargo.toml').read_text())['features']
        required, pending = set(), ['default']
        while pending:
            name = pending.pop()
            if name not in required:
                required.add(name)
                pending.extend(value for value in definitions[name] if value in definitions)
        engine_features = []
        for line in (out/'build.log').read_text(errors='replace').splitlines():
            try: item = json.loads(line)
            except json.JSONDecodeError: continue
            if (isinstance(item, dict) and item.get('reason') == 'compiler-artifact'
                and item.get('manifest_path') == str(source/'components/servo/Cargo.toml')):
                engine_features.append(item['features'])
        record['required_default_features'] = sorted(required)
        record['actual_servo_features'] = engine_features
        if record['returncode'] == 0 and not any(required <= set(flags) for flags in engine_features):
            record['returncode'] = 1
            record['error'] = 'actual Servo artifact omitted pinned default features'
        if record['returncode'] == 0:
            image = Path(env['CARGO_TARGET_DIR'])/triple/'release'/args.bin
            elf = module('m2_elf', SDK/'elf.py')
            # Staged in this build's own --out (new each time): a fixed path under target/ fails the second build in
            # a persistent tree, as every builder's is (tools/platform.py).
            record['native_elf'] = elf.stage_stripped(image, out/('servo-m2.elf' if args.bin == 'oscar-browser-native' else 'servo-window.elf'), arch)
            if args.bin == 'oscar-browser-window':
                # The latest browser, where the image builders and tools/ship.py take it from.
                latest = OUT/arch/args.bin
                latest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(record['native_elf']['staged'], latest)
        (out/'build.json').write_text(json.dumps(record, indent=2)+'\n')
        return record['returncode']
if __name__ == '__main__':
    sys.exit(main())
