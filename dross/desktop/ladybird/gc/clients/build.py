#!/usr/bin/env python3
"""Build original request, media, HTTP, crypto and database C++ libraries."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parents[1]
SDK = LADYBIRD.parents[1] / 'toolchain'
SQLITE_URL = 'https://static.crates.io/crates/libsqlite3-sys/libsqlite3-sys-0.36.0.crate'
SQLITE_SHA256 = '95b4103cffefa72eb8428cb6b47d6627161e51c2739fc5e3b734584157bc642a'


def run(command):
    print(' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), check=True)


def fetch(path, url, digest):
    if not path.exists() or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
        data = urllib.request.urlopen(url, timeout=120).read()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f'Checksum mismatch for {url}')
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    return path


def replace(path, before, after):
    text = path.read_text()
    if text.count(before) != 1:
        raise ValueError(f'Expected exactly one native patch anchor in {path}: {before}')
    path.write_text(text.replace(before, after))


def build(args):
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / 'build.json').unlink(missing_ok=True)
    spec = importlib.util.spec_from_file_location('ladybird_prepare', LADYBIRD / 'prepare.py')
    prepare = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(prepare)
    source = prepare.prepare(args.source)
    deps = json.loads(args.deps_manifest.read_text())
    icu = json.loads(args.icu_manifest.read_text())
    gc = json.loads((args.gc_build / 'build.json').read_text())
    for manifest in [deps, icu, gc]:
        if manifest['arch'] != args.arch:
            raise ValueError('Dependency architecture mismatch')
    staging = tempfile.TemporaryDirectory(prefix='prepare-', dir=args.out)
    generated = Path(staging.name)
    libraries = args.libraries
    for name in libraries:
        shutil.copytree(source / 'Libraries' / name, generated / name, dirs_exist_ok=True)
        (generated / name / 'Export.h').write_text(f'#pragma once\n#define {name[3:].upper()}_API\n')

    if 'LibRequests' in libraries:
        request = generated / 'LibRequests/Request.cpp'
        replace(request, '#include <LibCore/System.h>', '#include <LibCore/System.h>\n#include <LibCore/NativeChannelStream.h>\n#include <LibCore/native.h>')
        text = request.read_text().replace('(void)Core::System::close(fd);', '(void)ladybird_dross_handle_close(static_cast<u32>(fd));').replace('(void)Core::System::close(m_fd);', '(void)ladybird_dross_handle_close(static_cast<u32>(m_fd));')
        request.write_text(text)
        replace(request, 'auto payload = Core::ImmutableBytes::map_from_fd_range_and_close(fd, "request response"sv, static_cast<off_t>(offset), static_cast<size_t>(size));', '''auto payload = [&]() -> ErrorOr<Core::ImmutableBytes> {
        return Core::ImmutableBytes::adopt_mapped_file(TRY(Core::MappedFile::map_from_native_handle_range_and_close(fd, "request response"sv, static_cast<off_t>(offset), static_cast<size_t>(size))));
    }();''')
        replace(request, '    auto file = TRY(Core::File::adopt_fd(reader_fd, Core::File::OpenMode::Read));', '    auto file = Core::NativeChannelStream::adopt_handle(reader_fd);')
    if 'LibHTTP' in libraries:
        cache_entry = generated / 'LibHTTP/Cache/CacheEntry.cpp'
        text = cache_entry.read_text()
        text = '#include <LibCore/NativeChannelStream.h>\n#include <LibCore/native.h>\n' + text
        text = text.replace('Core::System::transfer_file_through_socket(', 'Core::NativeChannelStream::transfer_file(')
        text = text.replace('(void)Core::System::close(body_fd);', '(void)ladybird_dross_handle_close(static_cast<u32>(body_fd));')
        text = text.replace('TRY(Core::System::dup(opened_body_file->fd()))', 'TRY(export_body_file(opened_body_file->fd()))')
        text = text.replace('TRY(Core::System::dup(m_fd))', 'TRY(export_body_file(m_fd))')
        namespace = 'namespace HTTP {'
        if text.count(namespace) != 1:
            raise ValueError('HTTP cache native file export anchor changed')
        text = text.replace(namespace, namespace + '''
// CacheEntryBodyFile crosses the IPC boundary and therefore owns a raw File
// capability. CacheEntryReader::m_fd remains a process-local Core file ID.
static ErrorOr<int> export_body_file(int file_id)
{
    auto handle = ladybird_dross_file_export(file_id);
    if (handle < 0) return Error::from_errno(-handle);
    return static_cast<int>(handle);
}
''')
        cache_entry.write_text(text)

    cache = LADYBIRD / 'target/client-deps'
    pin = json.loads((HERE / 'hsts.json').read_text())
    hsts = fetch(cache / 'hsts.json', pin['url'], pin['sha256'])
    archive = fetch(cache / 'libsqlite3-sys-0.36.0.crate', SQLITE_URL, SQLITE_SHA256)
    with tarfile.open(archive, 'r:gz') as crate:
        header = crate.extractfile('libsqlite3-sys-0.36.0/sqlite3/sqlite3.h').read()
        if not (cache / 'sqlite3.h').exists() or (cache / 'sqlite3.h').read_bytes() != header:
            (cache / 'sqlite3.h').write_bytes(header)
    if 'LibHTTP' in libraries:
        run([sys.executable, '-B', source / 'Meta/Generators/generate_hsts_preload_data.py',
             '-h', generated / 'LibHTTP/HSTSPreloadData.h', '-c', generated / 'LibHTTP/HSTSPreloadData.cpp', '-p', hsts])
    if 'LibImageDecoders' in libraries:
        if args.image_decoder_header is None:
            raise ValueError('LibImageDecoders requires the generated RustFFI.h')
        shutil.copy2(args.image_decoder_header, generated / 'LibImageDecoders/RustFFI.h')
        shutil.copytree(source / 'Libraries/LibGfx/ImageFormats', generated / 'LibGfx/ImageFormats', dirs_exist_ok=True)
        run([sys.executable, '-B', source / 'Libraries/LibGfx/TIFFGenerator.py', '-o', generated / 'LibGfx/ImageFormats'])
    spec = importlib.util.spec_from_file_location('ladybird_dependencies', LADYBIRD / 'dependencies.py')
    dependencies = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(dependencies)
    generated = dependencies.publish_tree(generated, args.out / 'source')
    staging.cleanup()

    includes = [generated, args.ipc_build / 'source', args.gc_build / 'source', args.gc_build / 'ak/source',
                args.js_build / 'source', args.web_build / 'source', args.web_build / 'codegen/Services',
                args.web_build / 'Services', source / 'Services', source / 'Libraries', cache, *deps['includes'], *icu['includes']]
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic', '-ffunction-sections',
             '-fdata-sections', '-fno-omit-frame-pointer', '-D_GNU_SOURCE', '-DNDEBUG',
             '-Wno-user-defined-literals', '-Wno-unknown-warning-option']
    if args.arch == 'x86_64':
        flags.append('-mno-red-zone')
    flags += ['-I' + str(path) for path in includes]
    flags += ['-D' + definition for definition in icu['definitions']]
    commands, archives, endpoint_hashes = [], {}, {}
    endpoint_groups = {
        'LibRequests': [('codegen/Services/RequestServer', 4)],
        'LibImageDecoderClient': [('Services/ImageDecoder', 4)],
        'LibMediaClient': [('Services/MediaServer', 2)],
        'LibAudio': [('source/LibAudio', 2), ('Services/AudioServer', 2)],
        'LibMediaCodecs': [('source/LibMediaCodecs', 2), ('Services/VideoDecoderServer', 2)],
        'LibMedia': [('source/LibMedia/VideoPresentation', 2)],
    }
    for library in libraries:
        cmake = (source / 'Libraries' / library / 'CMakeLists.txt').read_text()
        files = re.search(r'set\(SOURCES\s*\n(.*?)\n\)', cmake, re.S).group(1).split()
        files = [name for name in files if name.endswith('.cpp')]
        if library == 'LibImageDecoders':
            files = [name.replace('${LIBGFX_IMAGE_FORMATS_DIR}', '../LibGfx/ImageFormats') for name in files]
            files.append('../LibGfx/ImageFormats/TIFFTagHandler.cpp')
        if library == 'LibMedia':
            files += ['FFmpeg/FFmpegAudioConverter.cpp', 'FFmpeg/FFmpegAudioDecoder.cpp', 'FFmpeg/FFmpegAudioEncoder.cpp', 'FFmpeg/FFmpegChannelLayout.cpp']
        if library == 'LibHTTP':
            files.append('HSTSPreloadData.cpp')
        objects = args.out / 'objects' / library
        objects.mkdir(parents=True, exist_ok=True)
        current = [[SDK / 'mesa/compiler.py', '--cxx', f'--dross-arch={args.arch}', *flags,
                    '-c', generated / library / name, '-o', objects / (name.replace('/', '-') + '.o')] for name in files]
        for folder, expected_count in endpoint_groups.get(library, []):
            endpoints = sorted((args.web_build / folder).glob('*Endpoint.cpp'))
            if len(endpoints) != expected_count:
                raise ValueError(f'{folder}: expected {expected_count} generated endpoint implementations, found {len(endpoints)}')
            for endpoint in endpoints:
                endpoint_hashes[str(endpoint)] = hashlib.sha256(endpoint.read_bytes()).hexdigest()
                current.append([SDK / 'mesa/compiler.py', '--cxx', f'--dross-arch={args.arch}', *flags,
                                '-c', endpoint, '-o', objects / ('ipc-' + endpoint.name + '.o')])
        with concurrent.futures.ThreadPoolExecutor(args.j) as executor:
            list(executor.map(run, current))
        commands += current
        archive = args.out / ('libladybird_' + library[3:].lower() + '_native.a')
        archive.unlink(missing_ok=True)
        run(['zig', 'ar', 'crs', archive, *[command[-1] for command in current]])
        archives[library] = str(archive)
    manifest = {'arch': args.arch, 'archives': archives, 'includes': [str(generated)],
                'archive_sha256': {name: hashlib.sha256(Path(path).read_bytes()).hexdigest() for name, path in archives.items()},
                'source': str(source), 'hsts': pin, 'sqlite_crate_sha256': SQLITE_SHA256,
                'gc_manifest': str(args.gc_build / 'build.json'), 'icu_manifest': str(args.icu_manifest),
                'native_deps_manifest': str(args.deps_manifest),
                'prepared_source_sha256': {str(p.relative_to(generated)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(generated.rglob('*')) if p.is_file()},
                'generated_endpoints_sha256': endpoint_hashes,
                'sqlite_header_sha256': hashlib.sha256((cache / 'sqlite3.h').read_bytes()).hexdigest(),
                'commands': [[str(x) for x in command] for command in commands]}
    (args.out / 'build.json').write_text(json.dumps(manifest, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['source', 'out', 'gc-build', 'ipc-build', 'js-build', 'web-build', 'deps-manifest', 'icu-manifest']:
        parser.add_argument('--' + name, type=lambda p: Path(p).resolve(), required=True)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
    parser.add_argument('--libraries', nargs='+', choices=['LibCrypto', 'LibDatabase', 'LibHTTP', 'LibRequests', 'LibImageDecoderClient', 'LibMediaClient', 'LibAudio', 'LibMedia', 'LibMediaCodecs', 'LibImageDecoders'], default=['LibCrypto', 'LibDatabase', 'LibHTTP', 'LibRequests', 'LibImageDecoderClient', 'LibMediaClient'])
    parser.add_argument('--image-decoder-header', type=lambda p: Path(p).resolve())
    parser.add_argument('-j', type=int, default=4)
    build(parser.parse_args())
