#!/usr/bin/env python3
"""Build the real native engine probe from private, recorded source patches.

Shared SDK preparation must be serialized with other native builders. This tool
does not use the verified host Servo tree or write to the Cargo registry.
"""
import argparse
import importlib.util
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import signal
import subprocess
import sys
import time

from native_sources import fetch_dependencies, host_elf_tools, host_libclang, prepare_components, source_locks, validate_dependency_fetch, validate_lock
from prepare import HERE, OUT, PIN, sha256

REPO = HERE.parents[2]
SDK = REPO / 'dross/toolchain'
PROBE = HERE / 'engine/native-probe'
COMPONENTS = ['mozjs_sys', 'mozjs_icu_collator', 'mozjs_icu_normalizer', 'libc']


def configuration_sources(files):
    # Make tracks C++/header dependency mtimes. Only configure/build-system
    # changes require discarding its backend; source-only fixes stay incremental.
    return {path: identity for path, identity in files.items()
            if Path(path).suffix in ['.py', '.configure', '.mozbuild', '.mk', '.in']
            or Path(path).name in ['makefile.cargo', 'moz.build', 'config.sub']}


def wrappers(arch, archive):
    directory = OUT / 'native-tools' / arch
    directory.mkdir(parents=True, exist_ok=True)
    compiler = SDK / 'mesa/compiler.py'
    ziglib = Path(json.loads(subprocess.check_output(['zig', 'env']))['lib_dir'])
    for name, extra in [('cc', []), ('cxx', ['--cxx'])]:
        # Do not pass the C++ archive during preprocessing, compiler discovery or
        # compilation. It is needed only by configure's native link checks.
        command = [str(compiler), f'--dross-arch={arch}', '-D_GNU_SOURCE=1', *extra]
        if name == 'cxx':
            # Native C++ applications use the C runtime entry point's standard
            # main linkage. Zig's freestanding mode otherwise mangles main and
            # -nostdlib suppresses its automatic C++ include search.
            command += ['-fhosted', '-isystem', str(ziglib / 'libcxx/include'),
                        '-isystem', str(ziglib / 'libcxxabi/include')]
        if arch == 'x86_64':
            command += ['-mno-red-zone']
        text = '#!/usr/bin/env python3\nimport os,sys\n'
        text += f'command = {command!r}\nargs = sys.argv[1:]\n'
        if arch == 'x86_64':
            # Zig's baseline disables EVEX512 independently of the upstream
            # per-file AVX512 flags. Enable it only for dispatched AVX512 units.
            text += "if any(a.startswith('-mavx512') for a in args): args += ['-mevex512']\n"
        elif arch == 'aarch64':
            # Zig 0.14.1 parses this GNU -march spelling as an unknown CPU.
            # Preserve the upstream per-unit ISA request using Zig's selector;
            # baseline units and runtime feature detection remain unchanged.
            text += "args = ['-mcpu=generic+v8_2a+i8mm' if a == '-march=armv8.2-a+i8mm' else a for a in args]\n"
        text += "compile_only = ['-c','-E','-S','--version','-v','-fsyntax-only','-dM','-dumpmachine','--print-search-dirs']\n"
        if name == 'cxx':
            text += f'if not any(a in args for a in compile_only): args += [{str(archive)!r}]\n'
        text += 'os.execv(command[0], command + args)\n'
        path = directory / name
        path.write_text(text)
        path.chmod(0o755)
    ar = directory / 'ar'
    ar.write_text('#!/bin/sh\nexec zig ar "$@"\n')
    ar.chmod(0o755)
    return directory


def execute(command, env, log, timeout):
    with log.open('w') as output:
        process = subprocess.Popen(command, cwd=PROBE, env=env, stdout=output,
                                   stderr=subprocess.STDOUT, start_new_session=True)
        try:
            return process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            return 'timeout'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
    parser.add_argument('--out', required=True, type=Path, help='Fresh retained evidence directory')
    parser.add_argument('--jobs', type=int, default=6)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--debug-checks', action='store_true', help='Build optimized DEBUG SpiderMonkey with protected-data checks')
    parser.add_argument('--check', action='store_true', help='Check Rust after building the actual C++ engine')
    args = parser.parse_args()
    evidence = args.out.resolve()
    if 'target' in evidence.parts or args.jobs < 1 or args.timeout < 1:
        parser.error('use evidence outside target/ and positive jobs/timeout')
    evidence.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, RUSTUP_TOOLCHAIN=PIN['rust_version'], CARGO_BUILD_JOBS=str(args.jobs))
    fetch_offline = env.get('CARGO_NET_OFFLINE')
    version = subprocess.check_output(['rustc', '-Vv'], env=env, text=True)
    if f'commit-hash: {PIN["rust_commit"]}\n' not in version:
        parser.error('native builds require the pinned Rust compiler')
    os.environ['RUSTUP_TOOLCHAIN'] = PIN['rust_version']
    spec = importlib.util.spec_from_file_location('native_sdk_prepare', SDK / 'prepare.py')
    sdk = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(sdk)
    library = sdk.prepare()
    native_runtime = SDK / f'target/build/{args.arch}-unknown-dross/release/libdross_c_runtime.a'
    if not native_runtime.exists():
        parser.error(f'build the native C runtime first: python3 {SDK / "build.py"} --arch {args.arch} {SDK / "c-runtime/Cargo.toml"}')
    archive = SDK / f'target/native-mozjs/{args.arch}/cxx/libnativecxx.a'
    tools = wrappers(args.arch, archive)
    native_key = f'{args.arch}_unknown_dross'
    libclang = host_libclang(env)
    elf_tools = host_elf_tools(env, libclang)
    env.update({key: tool['path'] for key, tool in elf_tools.items()})
    env.update(RUSTC_BOOTSTRAP='1', CARGO_NET_OFFLINE='true', __CARGO_TESTS_ONLY_SRC_ROOT=str(library),
               CARGO_TARGET_DIR=str(OUT / ('native-build-assertions' if args.debug_checks else 'native-build')),
               RUSTFLAGS=f'-C link-arg=-T{REPO / "dross/user/user.ld"} ' + sdk.overlay_rustflags(),
               MOZJS_FROM_SOURCE='1', LIBCLANG_PATH=libclang['directory'],
               DROSS_MOZJS_PROBE='1',
               HOST_CC='clang', HOST_CXX='clang++', HOST_AR='ar',
               DROSS_NATIVE_CXX_ARCHIVE=str(archive),
               CFLAGS='-O2', CXXFLAGS='-O2 -fno-exceptions -fno-rtti',
               ZLIB_NO_PKG_CONFIG='1', LIBZ_SYS_STATIC='1',
               PKG_CONFIG_ALLOW_CROSS='1', PKG_CONFIG_LIBDIR=str(tools / 'empty-pkg-config'))
    env.update({f'{name}_{native_key}': str(tools / binary) for name, binary in
                [('CC', 'cc'), ('CXX', 'cxx'), ('AR', 'ar')]})
    env[f'CPP_{native_key}'] = shlex.quote(str(tools / 'cc')) + ' -E'
    # The private wrapper supplies all native C++ headers and flags to the real
    # compiler. Bindgen consumes an explicit, separately recorded argument list.
    zig = json.loads(subprocess.check_output(['zig', 'env'], env=env, text=True))
    if zig['version'] != '0.14.1':
        parser.error('native C/C++ builds require pinned Zig 0.14.1')
    ziglib = Path(zig['lib_dir'])
    bindgen_flags = ['--target=' + args.arch + '-unknown-none-elf', '-nostdinc', '-nostdinc++',
                     '-isystem', str(ziglib / 'libcxx/include'),
                     '-isystem', str(ziglib / 'libcxxabi/include'),
                     '-isystem', str(ziglib / 'include'),
                     '-isystem', str(ziglib / f'libc/include/{args.arch}-linux-musl'),
                     '-isystem', str(ziglib / 'libc/include/generic-musl'),
                     '-I' + str(SDK / 'c-runtime/include'),
                     '-include', str(SDK / 'c-runtime/include/pthread.h'),
                     '-fhosted', '-femulated-tls', '-fno-builtin',
                     '-D_LIBCPP_HAS_THREAD_API_PTHREAD', '-U__linux__', '-U__linux', '-Ulinux',
                     '-U__gnu_linux__', '-D__dross__', '-D__unix__=1', '-D__unix=1', '-Dunix=1',
                     '-D_GNU_SOURCE=1']
    # Match the actual Zig 0.14.1 -O2 native C++ driver configuration, verified
    # by its macro dump and a real libclang parse. These are ABI/header settings.
    bindgen_flags += ['-D' + flag for flag in [
        '_LIBCPP_HAS_MUSL_LIBC', '_LIBCPP_DISABLE_VISIBILITY_ANNOTATIONS',
        '_LIBCPP_HAS_NO_VENDOR_AVAILABILITY_ANNOTATIONS', '_LIBCXXABI_DISABLE_VISIBILITY_ANNOTATIONS',
        '_LIBCPP_PSTL_BACKEND_SERIAL', '_LIBCPP_ABI_VERSION=1', '_LIBCPP_ABI_NAMESPACE=__1',
        '_LIBCPP_HARDENING_MODE=_LIBCPP_HARDENING_MODE_NONE']]
    response = tools / 'bindgen-flags.args'
    response.write_bytes('\0'.join(bindgen_flags).encode())
    env['DROSS_NATIVE_BINDGEN_FLAGS'] = str(response)
    record = {'pin': PIN, 'host': platform.platform(), 'rustc': version, 'zig': zig['version'],
              'libclang': libclang, 'host_elf_tools': elf_tools,
              'debug_checks': args.debug_checks, 'configure_runtime_archive': {'path': str(native_runtime), 'sha256': sha256(native_runtime)},
              'inputs': {}, 'environment': {key: value for key, value in env.items()
              if key in ['RUSTUP_TOOLCHAIN', 'RUSTC_BOOTSTRAP', '__CARGO_TESTS_ONLY_SRC_ROOT',
                         'CARGO_TARGET_DIR', 'CARGO_HOME', 'CARGO_NET_OFFLINE', 'RUSTFLAGS', 'MOZJS_FROM_SOURCE', 'LIBCLANG_PATH',
                         'DROSS_NATIVE_CXX_ARCHIVE', 'DROSS_NATIVE_BINDGEN_FLAGS', 'CARGO_BUILD_JOBS',
                         'DROSS_MOZJS_PROBE',
                         'CFLAGS', 'CXXFLAGS', 'ZLIB_NO_PKG_CONFIG', 'LIBZ_SYS_STATIC',
                         'PKG_CONFIG_ALLOW_CROSS', 'PKG_CONFIG_LIBDIR',
                         'HOST_CC', 'HOST_CXX', 'HOST_AR', 'READELF', 'OBJCOPY'] or key.endswith(native_key)},
              'bindgen_flags': bindgen_flags, 'lock': validate_lock(PROBE / 'Cargo.lock')}
    with source_locks(COMPONENTS):
        previous = OUT / f'native-configure-{args.arch}.json'
        old_state = OUT / 'native-state/mozjs_sys.json'
        if previous.exists() and old_state.exists():
            previous_record = json.loads(previous.read_text())
            if previous_record.get('source') == sha256(old_state):
                previous_record['source'] = configuration_sources(json.loads(old_state.read_text())['files'])
                previous.write_text(json.dumps(previous_record, sort_keys=True) + '\n')
            elif isinstance(previous_record.get('source'), dict):
                previous_record['source'] = configuration_sources(previous_record['source'])
                previous.write_text(json.dumps(previous_record, sort_keys=True) + '\n')
        record['sources'] = prepare_components(COMPONENTS, evidence / 'sources')
        # Rebuild from the recorded canonical sources. An existing archive may
        # predate newly required runtime units; its mere presence is not a cache
        # identity. Deterministic ar keeps unchanged source builds byte-identical.
        cxx_command = ['python3', str(SDK / 'mesa/build-cxx.py'), '--arch', args.arch,
                       '--out-dir', str(archive.parent)]
        result = execute(cxx_command, env, evidence / 'cxx.log', args.timeout)
        if result != 0:
            raise RuntimeError(f'native C++ runtime build failed: {result}')
        record['cxx_archive_sha256'] = sha256(archive)
        record['cxx_runtime_sources'] = json.loads((archive.parent / 'sources.json').read_text())
        record['cxx_runtime_configuration'] = json.loads((archive.parent / 'configuration.json').read_text())
        fetch_env = dict(env)
        if fetch_offline is None:
            fetch_env.pop('CARGO_NET_OFFLINE', None)
        else:
            fetch_env['CARGO_NET_OFFLINE'] = fetch_offline
        record['dependency_fetch'] = fetch_dependencies(
            PROBE / 'Cargo.toml', PROBE / 'Cargo.lock', sdk.OUT / f'{args.arch}-unknown-dross.json',
            fetch_env, evidence, args.timeout)
        env.update(record['dependency_fetch'].get('environment', {}))
        record['environment'].update(record['dependency_fetch'].get('environment', {}))
        if record['lock'] != validate_lock(PROBE / 'Cargo.lock'):
            raise ValueError('locked native dependency graph changed during fetch')
        source_state = json.loads((OUT / 'native-state/mozjs_sys.json').read_text())
        configure = {'source': configuration_sources(source_state['files']),
                     'environment': record['environment'], 'bindgen_flags': bindgen_flags,
                     'tools': {name: sha256(tools / name)
                               for name in ['cc', 'cxx', 'ar', 'bindgen-flags.args']},
                     'compiler': sha256(SDK / 'mesa/compiler.py'),
                     'native_headers': {str(p.relative_to(SDK)): sha256(p)
                                        for p in (SDK / 'c-runtime/include').rglob('*') if p.is_file()},
                     'cxx_archive': record['cxx_archive_sha256'], 'libclang': libclang}
        build_id = hashlib.sha256(json.dumps(configure, sort_keys=True).encode()).hexdigest()
        env['DROSS_NATIVE_BUILD_ID'] = build_id
        record['configure_identity'] = configure
        if not previous.exists() or json.loads(previous.read_text()) != configure:
            # Upstream make compares flag text, but wrapper/header contents are
            # also configuration inputs. Never reuse a partial failed backend.
            for path in (OUT / f'native-build/{args.arch}-unknown-dross/debug/build').glob('mozjs_sys-*/out/build'):
                shutil.rmtree(path)
        previous.write_text(json.dumps(configure, sort_keys=True) + '\n')
        for directory in [PROBE, HERE / 'engine/patches/mozjs_sys', HERE / 'tools']:
            for path in directory.rglob('*'):
                if path.is_file() and 'target' not in path.parts and '__pycache__' not in path.parts:
                    record['inputs'][str(path.relative_to(HERE))] = sha256(path)
        command = ['cargo', 'check' if args.check else 'rustc', '--locked', '--offline',
                   '--message-format=json-render-diagnostics', '--manifest-path', str(PROBE / 'Cargo.toml'),
                   '--target', str(sdk.OUT / f'{args.arch}-unknown-dross.json'),
                   '-Zjson-target-spec', '-Zbuild-std=std,panic_abort',
                   '-Zbuild-std-features=compiler-builtins-mem']
        if args.debug_checks:
            command += ['--release', '--features', 'mozjs/debugmozjs']
        if not args.check:
            # Pass this only to the final probe link, preserving dependency
            # caches while retaining every real unresolved-symbol diagnostic.
            command += ['--bin', 'dross-mozjs-probe', '--', '-C', 'link-arg=--error-limit=0']
        record['command'] = command
        receipt = evidence / 'build.json'
        receipt.write_text(json.dumps(record, indent=2) + '\n')
        receipt.write_text(json.dumps(record, indent=2) + '\n')
        started = time.monotonic()
        record['returncode'] = execute(command, env, evidence / 'build.log', args.timeout)
        record['seconds'] = time.monotonic() - started
        validate_dependency_fetch(record['dependency_fetch'])
        features = {}
        executables = []
        for line in (evidence / 'build.log').read_text(errors='replace').splitlines():
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            if not isinstance(message, dict) or message.get('reason') != 'compiler-artifact':
                continue
            features.setdefault(message['package_id'], set()).update(message['features'])
            if message.get('executable') and message['target']['name'] == 'dross-mozjs-probe':
                executables.append(Path(message['executable']))
        record['artifact_features'] = {package: sorted(flags) for package, flags in sorted(features.items())}
        record['feature_record_complete'] = record['returncode'] == 0
        if record['lock'] != validate_lock(PROBE / 'Cargo.lock'):
            raise ValueError('locked native dependency graph changed during compilation')
        if record['returncode'] == 0 and not args.check:
            if len(executables) != 1:
                raise ValueError('native engine build must produce exactly one probe executable')
            elf_spec = importlib.util.spec_from_file_location('native_probe_elf', SDK / 'elf.py')
            elf = importlib.util.module_from_spec(elf_spec)
            elf_spec.loader.exec_module(elf)
            record['native_elf'] = elf.stage_stripped(executables[0], OUT / 'native-artifacts' / evidence.name / 'native-mozjs.elf', args.arch)
        receipt.write_text(json.dumps(record, indent=2) + '\n')
    print(f'{evidence}: returncode={record["returncode"]}', flush=True)
    return 0 if record['returncode'] == 0 else 1


if __name__ == '__main__':
    sys.exit(main())
