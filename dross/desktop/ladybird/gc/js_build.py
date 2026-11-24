#!/usr/bin/env python3
"""Build the upstream C++ Unicode and JavaScript embedding libraries for Dross."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
SDK = HERE.parents[3] / 'dross/toolchain'


def run(command):
    print(' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), check=True)


def build(source, out, gc_build, icu_manifest, unicode_header, embedding_headers=None,
          textcodec_header=None, arch='x86_64', jobs=4, url_header=None, regex_header=None, native_deps_manifest=None, xml_header=None):
    spec = importlib.util.spec_from_file_location('ladybird_prepare', HERE.parent / 'prepare.py')
    prepare = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(prepare)
    source = prepare.prepare(source)
    icu = json.loads(icu_manifest.read_text())
    deps = json.loads(native_deps_manifest.read_text()) if native_deps_manifest else {'includes': []}
    if native_deps_manifest and deps['arch'] != arch:
        raise ValueError('Native dependency target architecture differs from the requested C++ architecture')
    if icu['arch'] != arch:
        raise ValueError('ICU target architecture differs from the requested C++ architecture')
    gc_manifest = json.loads((gc_build / 'build.json').read_text())
    if gc_manifest['arch'] != arch:
        raise ValueError('LibGC target architecture differs from the requested C++ architecture')
    libraries = ['LibUnicode']
    if embedding_headers is not None:
        if textcodec_header is None:
            raise ValueError('LibJS requires the LibTextCodec generated RustFFI header')
        libraries += ['LibJS', 'LibSyntax', 'LibTextCodec', 'LibCoreIntegration']
    if url_header is not None or regex_header is not None:
        if url_header is None or regex_header is None:
            raise ValueError('The URL and Regex libraries require both generated headers')
        libraries += ['LibURL', 'LibRegex', 'LibFileSystem']
    if xml_header is not None:
        libraries += ['LibXML']
    out.mkdir(parents=True, exist_ok=True)
    staging = tempfile.TemporaryDirectory(prefix='prepare-', dir=out)
    generated = Path(staging.name)
    for name in libraries:
        shutil.copytree(source / 'Libraries' / ('LibCore' if name == 'LibCoreIntegration' else name), generated / name, dirs_exist_ok=True)
    if 'LibCoreIntegration' in libraries:
        version = re.search(r'project\(ladybird\s+VERSION\s+(\S+)', (source / 'CMakeLists.txt').read_text()).group(1)
        variables = {'LADYBIRD_BROWSER_VERSION': version, 'CMAKE_BUILD_TYPE': 'Release',
                     'browser_product_name': 'Ladybird', 'browser_release_stage': '',
                     'browser_is_release_build': '0', 'browser_is_final_release': '0'}
        header = (source / 'Libraries/LibCore/BrowserVersion.h.in').read_text()
        for name, value in variables.items():
            header = header.replace('@' + name + '@', value)
        (generated / 'LibCore').mkdir(exist_ok=True)
        (generated / 'LibCore/BrowserVersion.h').write_text(header)
        path = generated / 'LibCoreIntegration/StandardPaths.cpp'
        text = path.read_text()
        text = text.replace('    auto* pwd = getpwuid(getuid());', '''#if defined(AK_OS_DROSS)
    // Every path is relative to the explicitly delegated filesystem root.
    ByteString path = "/";
#else
    auto* pwd = getpwuid(getuid());''').replace('    endpwent();', '    endpwent();\n#endif')
        text = text.replace('#elif defined(AK_OS_LINUX)\n    auto uid = getuid();', '''#elif defined(AK_OS_DROSS)
    builder.append(tempfile_directory());
#elif defined(AK_OS_LINUX)
    auto uid = getuid();''')
        path.write_text(text)
        path = generated / 'LibCoreIntegration/TimeZone.cpp'
        text = path.read_text().replace('    tzset();', '''#if !defined(AK_OS_DROSS)
    tzset();
#endif''')
        path.write_text(text)
    if 'LibFileSystem' in libraries:
        path = generated / 'LibFileSystem/FileSystem.cpp'
        text = path.read_text()
        text = text.replace('#include <LibCore/System.h>', '#include <LibCore/System.h>\n#include <AK/Array.h>\nextern "C" intptr_t ladybird_dross_realpath(unsigned char const*, size_t, unsigned char*, size_t);\nextern "C" unsigned ladybird_dross_umask(unsigned);\nextern "C" int ladybird_dross_disk_space(unsigned char const*, size_t, uint64_t*, uint64_t*);')
        before = '''    ByteString dep_path = path;
    char* real_path = realpath(dep_path.characters(), nullptr);
    ScopeGuard free_path = [real_path]() { free(real_path); };

    if (!real_path)
        return Error::from_syscall("realpath"sv, errno);

    return ByteString { real_path, strlen(real_path) };'''
        assert text.count(before) == 1
        text = text.replace(before, '''    Array<u8, 4096> bytes;
    auto count = ladybird_dross_realpath(reinterpret_cast<u8 const*>(path.characters_without_null_termination()), path.length(), bytes.data(), bytes.size());
    if (count < 0) return Error::from_errno(-count);
    return ByteString { reinterpret_cast<char const*>(bytes.data()), static_cast<size_t>(count) };''')
        text = text.replace('umask(0)', 'ladybird_dross_umask(0)').replace('umask(my_umask)', 'ladybird_dross_umask(my_umask)')
        before = '''#else
    struct statvfs stats {};'''
        assert text.count(before) == 1
        text = text.replace(before, '''#elif defined(__dross__)
    u64 total_bytes, free_bytes;
    auto result = ladybird_dross_disk_space(reinterpret_cast<u8 const*>(path.string().characters()), path.string().length(), &total_bytes, &free_bytes);
    if (result < 0) return Error::from_errno(-result);
    return DiskSpace { .free_bytes = free_bytes, .total_bytes = total_bytes };
#else
    struct statvfs stats {};''')
        path.write_text(text)
    for name, macro in [('LibUnicode', 'UNICODE_API'), ('LibJS', 'JS_API'),
                        ('LibTextCodec', 'TEXTCODEC_API'), ('LibGfx', 'GFX_API'),
                        ('LibURL', 'URL_API'), ('LibRegex', 'REGEX_API'), ('LibFileSystem', 'FILESYSTEM_API'), ('LibXML', 'XML_API')]:
        (generated / name).mkdir(parents=True, exist_ok=True)
        (generated / name / 'Export.h').write_text(f'#pragma once\n#define {macro}\n')
    shutil.copy2(unicode_header, generated / 'LibUnicode/RustFFI.h')
    headers = [unicode_header]
    for name, header in [('LibURL', url_header), ('LibRegex', regex_header), ('LibXML', xml_header)]:
        if header is not None:
            shutil.copy2(header, generated / name / 'RustFFI.h')
            headers.append(header)
    if embedding_headers is not None:
        (generated / 'LibJS/Embedding').mkdir(parents=True, exist_ok=True)
        for name in ['ABI.h', 'Layout.h']:
            header = embedding_headers / 'LibJS/Embedding' / name
            shutil.copy2(header, generated / 'LibJS/Embedding' / name)
            headers.append(header)
        shutil.copy2(textcodec_header, generated / 'LibTextCodec/RustFFI.h')
        headers.append(textcodec_header)
    spec = importlib.util.spec_from_file_location('ladybird_dependencies', HERE.parent / 'dependencies.py')
    dependencies = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(dependencies)
    generated = dependencies.publish_tree(generated, out / 'source')
    staging.cleanup()
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic',
             '-ffunction-sections', '-fdata-sections', '-fno-omit-frame-pointer',
             '-D_GNU_SOURCE', '-DNDEBUG', '-DLIBJS_STATIC_DEFINE',
             '-Wno-user-defined-literals', '-Wno-unknown-warning-option']
    if arch == 'x86_64':
        flags.append('-mno-red-zone')
    for include in [generated, gc_build / 'source', gc_build / 'ak/source',
                    source / 'Libraries', *icu['includes'], *deps['includes']]:
        flags.append('-I' + str(include))
    flags += ['-D' + definition for definition in icu['definitions']]
    commands = []
    archives = {}
    for library in libraries:
        if library == 'LibCoreIntegration':
            files = ['StandardPaths.cpp', 'TimeZone.cpp', 'MimeData.cpp', 'ArgsParser.cpp', 'Version.cpp', 'CrashHandlerUnimplemented.cpp', 'SharedVersion.cpp',
                     'TimeZoneWatcherUnimplemented.cpp', 'GeolocationProvider.cpp', 'GeolocationProviderUnimplemented.cpp', 'Platform/MemoryPressureUnimplemented.cpp']
        else:
            cmake = (source / 'Libraries' / library / 'CMakeLists.txt').read_text()
            files = re.search(r'set\(SOURCES\s*\n(.*?)\n\)', cmake, re.S).group(1).split()
        objects = out / 'objects' / library
        objects.mkdir(parents=True, exist_ok=True)
        current = []
        for filename in files:
            cpp = generated / library / filename
            obj = objects / (filename.replace('/', '-') + '.o')
            # LibTextCodec uses a local <RustFFI.h>, unlike LibUnicode's qualified include.
            local_flags = ['-I' + str(generated / library)] if library in ['LibTextCodec', 'LibRegex', 'LibURL', 'LibXML'] else []
            if library == 'LibURL':
                local_flags.append('-DENABLE_RUST')
            current.append([SDK / 'mesa/compiler.py', '--cxx', f'--dross-arch={arch}',
                            *flags, *local_flags, '-c', cpp, '-o', obj])
        with concurrent.futures.ThreadPoolExecutor(jobs) as executor:
            list(executor.map(run, current))
        commands += current
        archive = out / ('libladybird_' + library[3:].lower() + '_native.a')
        archive.unlink(missing_ok=True)
        run(['zig', 'ar', 'crs', archive, *[command[-1] for command in current]])
        archives[library] = str(archive)
    manifest = {'arch': arch, 'source': str(source), 'gc_manifest': str(gc_build / 'build.json'),
                'icu_manifest': str(icu_manifest), 'archives': archives,
                'native_deps_manifest': str(native_deps_manifest) if native_deps_manifest else None,
                'headers': {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in headers},
                'includes': [str(generated)],
                'prepared_source_sha256': {str(p.relative_to(generated)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(generated.rglob('*')) if p.is_file()},
                'commands': [[str(x) for x in command] for command in commands]}
    (out / 'build.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ['source', 'out', 'gc-build', 'icu-manifest', 'unicode-header']:
        parser.add_argument('--' + flag, type=Path, required=True)
    for flag in ['embedding-headers', 'textcodec-header', 'url-header', 'regex-header', 'xml-header', 'native-deps-manifest']:
        parser.add_argument('--' + flag, type=Path)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
    parser.add_argument('-j', type=int, default=4)
    args = parser.parse_args()
    build(args.source.resolve(), args.out.resolve(), args.gc_build.resolve(),
          args.icu_manifest.resolve(), args.unicode_header.resolve(),
          args.embedding_headers.resolve() if args.embedding_headers else None,
          args.textcodec_header.resolve() if args.textcodec_header else None, args.arch, args.j,
          args.url_header.resolve() if args.url_header else None,
          args.regex_header.resolve() if args.regex_header else None,
          args.native_deps_manifest.resolve() if args.native_deps_manifest else None,
          args.xml_header.resolve() if args.xml_header else None)
