#!/usr/bin/env python3
"""Build pinned native HTTP/2, HTTP/3 and QUIC libraries with OpenSSL crypto."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SDK = ROOT.parents[1] / 'toolchain'
sys.path.insert(0, str(ROOT))
from dependencies import fetch, unpack, native_toolchain_identity, native_toolchain_flag, prepare_cmake_cache


def build(arch, out, dependency_manifest, jobs):
    out.mkdir(parents=True, exist_ok=True)
    (out / 'build.json').unlink(missing_ok=True)
    pins = json.loads((HERE / 'protocols-pins.json').read_text())
    dependencies = json.loads(dependency_manifest.read_text())
    if dependencies['arch'] != arch:
        raise ValueError('Protocol and crypto library architectures differ')
    native_prefix = Path(dependencies['prefix'])
    prefix = out / 'install'
    tools = out / 'tools'
    tools.mkdir(exist_ok=True)
    wrappers = {}
    for name, arguments in [('cc', [str(SDK / 'mesa/compiler.py'), '--dross-arch=' + arch]),
                            ('cxx', [str(SDK / 'mesa/compiler.py'), '--cxx', '--dross-arch=' + arch]),
                            ('ar', ['zig', 'ar']), ('ranlib', ['zig', 'ranlib'])]:
        path = tools / name
        path.write_text('#!/usr/bin/env python3\nimport os,sys\nargs=' + repr(arguments) + '+sys.argv[1:]\nos.execvp(args[0],args)\n')
        path.chmod(0o755)
        wrappers[name] = path
    flags = '-O2 -D_GNU_SOURCE -fno-pic -ffunction-sections -fdata-sections ' + native_toolchain_flag()
    if arch == 'x86_64':
        flags += ' -mno-red-zone'
    toolchain = out / 'toolchain.cmake'
    toolchain.write_text('\n'.join([
        'set(CMAKE_SYSTEM_NAME Generic)', f'set(CMAKE_SYSTEM_PROCESSOR {arch})',
        f'set(CMAKE_C_COMPILER "{wrappers["cc"]}")', f'set(CMAKE_CXX_COMPILER "{wrappers["cxx"]}")',
        f'set(CMAKE_AR "{wrappers["ar"]}")', f'set(CMAKE_RANLIB "{wrappers["ranlib"]}" CACHE FILEPATH "Native ELF ranlib" FORCE)',
        'set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)', f'set(CMAKE_C_FLAGS "{flags}" CACHE STRING "Native C flags" FORCE)',
        f'set(CMAKE_CXX_FLAGS "{flags} -fno-exceptions -frtti" CACHE STRING "Native C++ flags" FORCE)',
        f'set(CMAKE_FIND_ROOT_PATH "{prefix};{native_prefix}")',
        'set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)', 'set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)',
        'set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)', 'set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)',
    ]) + '\n')
    sources = {}
    for name, pin in pins.items():
        archive = fetch(pin['url'], ROOT / 'target/dependencies' / (name + '.tar.gz'), pin['sha512'])
        with tarfile.open(archive) as packed:
            archive_prefix = packed.getmembers()[0].name + '/'
        sources[name] = unpack(archive, out / 'source' / name, archive_prefix)
    # GitHub archives omit git submodules. Match vcpkg's explicit sfparse pin;
    # nghttp3's original CMake builds it as part of the protocol library.
    vendor = sources['nghttp3'] / 'lib/sfparse'
    vendor.mkdir(exist_ok=True)
    for name in ['sfparse.c', 'sfparse.h', 'COPYING']:
        shutil.copy2(sources['sfparse'] / name, vendor / name)
    for name in ['nghttp3', 'ngtcp2']:
        diagnostic = sources[name] / 'lib' / (name + '_unreachable.c')
        text = diagnostic.read_text()
        anchor = '#  ifndef WIN32\n'
        if text.count(anchor) != 1:
            raise ValueError(f'{name}: unreachable diagnostic port anchor changed')
        diagnostic.write_text(text.replace(anchor, '#  if defined(__dross__)\n  (void)fwrite(buf, 1, (size_t)rv, stderr);\n  (void)fflush(stderr);\n#  elif !defined(WIN32)\n'))
    commands = []

    def run(command):
        command = [str(x) for x in command]
        commands.append(command)
        print(' '.join(command), flush=True)
        subprocess.run(command, check=True)

    for name in ['nghttp2', 'nghttp3', 'ngtcp2']:
        options = ['-DENABLE_LIB_ONLY=ON', '-DBUILD_TESTING=OFF']
        if name == 'nghttp2':
            options += ['-DBUILD_STATIC_LIBS=ON', '-DBUILD_SHARED_LIBS=OFF', '-DENABLE_DOC=OFF',
                        '-DCMAKE_DISABLE_FIND_PACKAGE_Python3=ON']
            targets = ['nghttp2_static']
        else:
            options += ['-DENABLE_STATIC_LIB=ON', '-DENABLE_SHARED_LIB=OFF']
            targets = [name + '_static']
        if name == 'ngtcp2':
            options += ['-DENABLE_OPENSSL=ON', '-DOPENSSL_USE_STATIC_LIBS=TRUE',
                        '-DHAVE_EXPLICIT_BZERO=OFF', '-DHAVE_MEMSET_S=OFF',
                        '-DOPENSSL_ROOT_DIR=' + str(native_prefix),
                        '-DOPENSSL_INCLUDE_DIR=' + str(native_prefix / 'include'),
                        '-DOPENSSL_CRYPTO_LIBRARY=' + str(native_prefix / 'lib/libcrypto.a'),
                        '-DOPENSSL_SSL_LIBRARY=' + str(native_prefix / 'lib/libssl.a')]
            targets.append('ngtcp2_crypto_ossl_static')
        directory = out / 'build' / name
        fresh, stamp, key = prepare_cmake_cache(directory)
        run(['cmake', *fresh, '-G', 'Ninja', '-S', sources[name], '-B', directory,
             '-DCMAKE_TOOLCHAIN_FILE=' + str(toolchain), '-DCMAKE_BUILD_TYPE=Release',
             '-DCMAKE_INSTALL_PREFIX=' + str(prefix), '-DCMAKE_INSTALL_LIBDIR=lib', *options])
        stamp.write_text(json.dumps(key, indent=2) + '\n')
        run(['cmake', '--build', directory, '-j', jobs, '--target', *targets])
        run(['cmake', '--install', directory])
    archives = {name: str(prefix / 'lib' / ('lib' + name + '.a')) for name in ['nghttp2', 'nghttp3', 'ngtcp2', 'ngtcp2_crypto_ossl']}
    for path in archives.values():
        if not Path(path).is_file():
            raise ValueError(f'Missing expected protocol archive: {path}')
    manifest = {'arch': arch, 'pins': pins, 'includes': [str(prefix / 'include')], 'toolchain': native_toolchain_identity(),
                'definitions': ['NGHTTP2_STATICLIB', 'NGHTTP3_STATICLIB', 'NGTCP2_STATICLIB'],
                'archives': archives,
                'archive_sha256': {name: hashlib.sha256(Path(path).read_bytes()).hexdigest() for name, path in archives.items()},
                'native_dependencies': str(dependency_manifest),
                'crypto_archive_sha256': {name: hashlib.sha256((native_prefix / 'lib' / ('lib' + name + '.a')).read_bytes()).hexdigest() for name in ['crypto', 'ssl']},
                'commands': commands}
    (out / 'build.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out / 'build.json')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--out', type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument('--native-deps-manifest', type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument('-j', type=int, default=4)
    args = parser.parse_args()
    build(args.arch, args.out, args.native_deps_manifest, args.j)
