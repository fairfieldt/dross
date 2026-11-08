"""Pinned RV64 musl development tool closure, never executed on the host."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import struct
import tarfile
import urllib.request

LOCK = Path(__file__).with_name('tools-riscv64.lock')
DISK = '/disk/tools'
MAX_PAYLOAD = 1536 * 1024 * 1024
COMMANDS = {'rustc': 'usr/local/bin/rustc', 'rustdoc': 'usr/local/bin/rustdoc',
            'cargo': 'usr/local/bin/cargo',
            'git': 'usr/bin/git',
            'rust-analyzer': 'usr/local/bin/rust-analyzer',
            **{n: 'usr/bin/' + n for n in ['gcc', 'as', 'ld', 'ar', 'nm', 'ranlib',
                                         'strip', 'objdump', 'readelf', 'make']},
            'cc': 'usr/bin/gcc'}


def file_sha256(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def safe_name(name):
    path = PurePosixPath(name)
    if path.is_absolute() or '..' in path.parts or not path.parts:
        raise ValueError(f'unsafe archive path: {name}')
    return str(path)


def normalize_link(name, target):
    loader = '/lib/ld-musl-riscv64.so.1'
    combined = os.path.normpath(str(PurePosixPath(name).parent / target))
    if target == loader or combined == loader.lstrip('/'):
        return loader  # Development libc.so uses the profile's existing loader.
    if target.startswith('/'):
        return os.path.relpath(target.lstrip('/'), str(PurePosixPath(name).parent))
    safe_name(combined)
    return target


def elf_record(data, name):
    if data[:4] != b'\x7fELF':
        return None
    if len(data) < 64 or data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != 243:
        raise ValueError(f'{name}: expected RV64 ELF64 little-endian')
    kind = int.from_bytes(data[16:18], 'little')
    if kind not in (1, 2, 3):
        raise ValueError(f'{name}: unexpected ELF type {kind}')
    phoff = int.from_bytes(data[32:40], 'little')
    entsize, count = struct.unpack_from('<HH', data, 54)
    if count > 256 or count and (entsize < 56 or phoff + entsize * count > len(data)):
        raise ValueError(f'{name}: invalid program headers')
    headers = [struct.unpack_from('<IIQQQQQQ', data, phoff + i * entsize) for i in range(count)]
    interpreter = None
    dynamic = []
    for typ, flags, offset, va, pa, size, mem, align in headers:
        if offset + size > len(data):
            raise ValueError(f'{name}: truncated segment')
        if typ == 3:
            interpreter = data[offset:offset + size].rstrip(b'\0').decode()
            if interpreter != '/lib/ld-musl-riscv64.so.1':
                raise ValueError(f'{name}: unexpected interpreter {interpreter}')
        if typ == 2:
            dynamic = [struct.unpack_from('<qQ', data, i) for i in range(offset, offset + size - 15, 16)]
    values = dict(dynamic)
    strings = b''
    if 5 in values:
        address = values[5]
        for typ, flags, offset, va, pa, size, mem, align in headers:
            if typ == 1 and va <= address < va + size:
                start = offset + address - va
                strings = data[start:start + values.get(10, size)]
                break
        if not strings:
            raise ValueError(f'{name}: dynamic string table not mapped')
    def string(offset):
        if offset >= len(strings):
            raise ValueError(f'{name}: invalid dynamic string offset')
        return strings[offset:].split(b'\0', 1)[0].decode()
    entry = int.from_bytes(data[24:32], 'little')
    executable_entry = any(typ == 1 and flags & 1 and va <= entry < va + mem
                           for typ, flags, offset, va, pa, size, mem, align in headers)
    return {'machine': 243, 'type': kind, 'entry': entry,
            'entry_in_executable_load': executable_entry, 'interpreter': interpreter,
            'needed': [string(v) for k, v in dynamic if k == 1],
            'soname': next((string(v) for k, v in dynamic if k == 14), None),
            'rpath': [string(v) for k, v in dynamic if k in (15, 29)]}


def archive_elf_count(data, name):
    if not data.startswith(b'!<arch>\n'):
        return 0
    offset, count = 8, 0
    while offset < len(data):
        if offset + 60 > len(data) or data[offset + 58:offset + 60] != b'`\n':
            raise ValueError(f'{name}: malformed ar member')
        size = int(data[offset + 48:offset + 58])
        start = offset + 60
        if start + size > len(data):
            raise ValueError(f'{name}: truncated ar member')
        member = data[start:start + size]
        if member[:4] == b'\x7fELF':
            elf_record(member, name + ':ar-member')
            count += 1
        offset = start + size + size % 2
    return count


def wrapper(command):
    # Compiler-only library paths do not escape into Cargo-run applications.
    # Rust executables use their audited $ORIGIN RPATH within the disk tree.
    extra = ''
    if command in ('rustc', 'rustdoc'):
        extra = f' --sysroot={DISK}/usr/local'
    if command in ('gcc', 'cc'):
        extra = f' --sysroot={DISK}'
    library_environment = 'unset LD_LIBRARY_PATH' if command in ('rustc', 'rustdoc', 'cargo', 'rust-analyzer', 'make') else f'export LD_LIBRARY_PATH={DISK}/usr/lib:/lib:/usr/lib'
    git_environment = f'export GIT_EXEC_PATH={DISK}/usr/libexec/git-core\nexport GIT_TEMPLATE_DIR={DISK}/usr/share/git-core/templates\nexport GIT_SSL_CAINFO={DISK}/etc/ssl/certs/ca-certificates.crt' if command == 'git' else ''
    return f'''#!/bin/sh
unset LD_PRELOAD
export PATH={DISK}/wrappers:/usr/local/bin:/usr/bin:/bin
{library_environment}
{git_environment}
export TMPDIR=/disk/.tmp-tools
export CARGO_HOME=/disk/.cargo
export XDG_CACHE_HOME=/disk/.cache
export RUSTC={DISK}/wrappers/rustc
export RUST_SRC_PATH={DISK}/usr/local/lib/rustlib/src/rust/library
export GCC_EXEC_PREFIX={DISK}/usr/lib/gcc/
export COMPILER_PATH={DISK}/usr/libexec/gcc/riscv64-alpine-linux-musl/15.2.0:{DISK}/usr/bin
export LIBRARY_PATH={DISK}/usr/lib
exec {DISK}/{COMMANDS[command]}{extra} "$@"
'''.encode()


def root_links():
    return {'usr/local/bin/' + n: DISK + '/wrappers/' + n for n in COMMANDS}


def configure_root(archive, manifest, loader_bytes):
    """Add command links only; never replace root libraries or musl search policy."""
    existing = {member.name: member for member in archive.getmembers()}
    loader = 'lib/ld-musl-riscv64.so.1'
    if loader not in existing or not existing[loader].isfile():
        raise ValueError('profile must provide its existing regular musl loader')
    if len(loader_bytes) != existing[loader].size or sum(m.name == loader for m in archive.getmembers()) != 1:
        raise ValueError('ambiguous profile loader')
    elf_record(loader_bytes, loader)
    manifest['profile_loader_sha256'] = hashlib.sha256(loader_bytes).hexdigest()
    for alias in ['lib/libc.so', 'lib/libc.musl-riscv64.so.1']:
        if alias not in existing or not existing[alias].issym() or existing[alias].linkname != '/' + loader:
            raise ValueError(f'profile must provide its existing loader alias: {alias}')
    def directories(path):
        if path in ('', '.'):
            return
        directories(str(PurePosixPath(path).parent))
        if path in existing:
            if not existing[path].isdir():
                raise ValueError(f'non-directory tool parent in RAM root: {path}')
            return
        info = tarfile.TarInfo(path)
        info.type, info.mode = tarfile.DIRTYPE, 0o755
        archive.addfile(info)
        existing[path] = info
    for name, target in root_links().items():
        if name in existing:
            raise ValueError(f'tool command collides with RAM root: {name}')
        directories(str(PurePosixPath(name).parent))
        info = tarfile.TarInfo(name)
        info.type, info.linkname, info.mode = tarfile.SYMTYPE, target, 0o777
        archive.addfile(info)
    # A small immutable identity record belongs in RAM; tool bytes stay on disk.
    identity = json.dumps({key: manifest[key] for key in
                           ['architecture', 'lock_sha256', 'archive', 'profile_loader_sha256']},
                          indent=2).encode()
    name = 'etc/dross-tools.json'
    if name in existing:
        raise ValueError('duplicate tool metadata in RAM root')
    directories('etc')
    info = tarfile.TarInfo(name)
    info.size = len(identity)
    archive.addfile(info, io.BytesIO(identity))


def fetch_file(entry, cache):
    path = cache / entry['filename']
    if not path.exists():
        partial = path.with_suffix('.partial')
        with urllib.request.urlopen(entry['url'], timeout=120) as response, partial.open('wb') as dest:
            while chunk := response.read(1024 * 1024):
                dest.write(chunk)
        partial.replace(path)
    if path.stat().st_size != entry['bytes'] or file_sha256(path) != entry['sha256']:
        raise ValueError(f'{path.name}: checksum/size mismatch')
    return path


def rust_rpath_aliases(files):
    """Close official Rust's relative RPATH without a global library-path change."""
    sonames = {r['elf']['soname']: n for n, r in files.items() if 'elf' in r and r['elf']['soname']}
    aliases = {}
    for name, record in files.items():
        if not name.startswith('usr/local/') or 'elf' not in record:
            continue
        origin = str(PurePosixPath(name).parent)
        paths = [os.path.normpath(p.replace('$ORIGIN', origin))
                 for value in record['elf']['rpath'] for p in value.split(':')]
        for dependency in record['elf']['needed']:
            if dependency in ('libc.so', 'libc.musl-riscv64.so.1'):
                continue
            source = sonames[dependency]
            if any(path + '/' + dependency in files for path in paths):
                continue
            if not paths or not paths[0].startswith('usr/local/'):
                raise ValueError(f'{name}: unsupported Rust RPATH')
            target = safe_name(paths[0] + '/' + dependency)
            aliases[target] = os.path.relpath(source, paths[0])
    return aliases


def validate_manifest(manifest):
    files = manifest['files']
    external = '/lib/ld-musl-riscv64.so.1'
    def resolve(name, seen=()):
        if name in seen or len(seen) > 32:
            raise ValueError(f'cyclic tool link: {name}')
        if name not in files:
            if any(key.startswith(name + '/') for key in files):
                return name  # Parent directory established by actual descendants.
            raise ValueError(f'dangling tool link: {name}')
        record = files[name]
        if record.get('type') != 'link':
            return name
        target = record['target']
        if target == external:
            return external
        combined = os.path.normpath(str(PurePosixPath(name).parent / target))
        safe_name(combined)
        return resolve(combined, (*seen, name))
    for name, record in files.items():
        if record.get('type') == 'link':
            resolve(name)
    sonames = {record['elf']['soname']: name for name, record in files.items()
               if 'elf' in record and record['elf']['soname']}
    # The profile's existing loader is provided, never a disk replacement.
    provided = {'libc.so', 'libc.musl-riscv64.so.1'}
    needed = sorted({dependency for record in files.values() if 'elf' in record
                     for dependency in record['elf']['needed']})
    missing = set(needed) - sonames.keys() - provided
    if missing:
        raise ValueError('missing tool shared libraries: ' + ', '.join(sorted(missing)))
    for command, path in COMMANDS.items():
        name = resolve(path)
        record = files[name].get('elf', {})
        if record.get('type') not in (2, 3) or not record.get('entry_in_executable_load'):
            raise ValueError(f'command has no executable ELF entry: {command}')
    for name in ['usr/libexec/gcc/riscv64-alpine-linux-musl/15.2.0/cc1',
                 'usr/lib/gcc/riscv64-alpine-linux-musl/15.2.0/libgcc.a',
                 'usr/include/stdio.h', 'usr/lib/libc.a',
                 'usr/local/lib/rustlib/riscv64gc-unknown-linux-musl/lib',
                 'usr/local/lib/rustlib/src/rust/library/core/src/lib.rs']:
        if not any(key == name or key.startswith(name + '/') for key in files):
            raise ValueError(f'missing compiler/sysroot input: {name}')
    manifest['dependency_audit'] = {'needed': needed, 'sonames': sonames,
                                    'provided_by_existing_runtime': sorted(provided),
                                    'missing': [], 'links_checked': sum(r.get('type') == 'link' for r in files.values())}


def pack(out, cache):
    out.mkdir(parents=True, exist_ok=True)
    cache.mkdir(parents=True, exist_ok=True)
    lock = json.loads(LOCK.read_text())
    if lock['architecture'] != 'riscv64':
        raise ValueError('wrong tool architecture')
    manifest = {'architecture': 'riscv64', 'lock_sha256': hashlib.sha256(LOCK.read_bytes()).hexdigest(),
                'inputs': lock, 'files': {}, 'runtime_loader': '/lib/ld-musl-riscv64.so.1',
                'runtime_libs_overridden': False, 'root_links': root_links(),
                'payload_bytes': 0, 'archive_elf_members': 0, 'skipped_runtime': [],
                'package_metadata': {}}
    target = out / 'tools.tar'
    with tarfile.open(target.with_suffix('.partial'), 'w', format=tarfile.PAX_FORMAT) as result:
        def add(name, content=None, mode=0o644, link=None):
            name = safe_name(name)
            if name in manifest['files']:
                previous = manifest['files'][name]
                if content is not None and previous.get('sha256') == hashlib.sha256(content).hexdigest():
                    return
                if link is not None and previous.get('target') == link:
                    return
                raise ValueError(f'conflicting tool member: {name}')
            info = tarfile.TarInfo('tools/' + name)
            info.mode = mode & 0o777
            if link is not None:
                if '\0' in link:
                    raise ValueError('invalid link')
                # Keep target links inside the tool tree, except the existing
                # runtime loader used by libc.so for dynamic C linking.
                link = normalize_link(name, link)
                info.type, info.linkname = tarfile.SYMTYPE, link
                result.addfile(info)
                manifest['files'][name] = {'type': 'link', 'target': link}
            else:
                record = {'bytes': len(content), 'sha256': hashlib.sha256(content).hexdigest(), 'mode': info.mode}
                elf = elf_record(content, name)
                if elf:
                    record['elf'] = elf
                manifest['archive_elf_members'] += archive_elf_count(content, name)
                manifest['payload_bytes'] += len(content)
                if manifest['payload_bytes'] > MAX_PAYLOAD:
                    raise ValueError('tools exceed 1.5GiB payload budget')
                info.size = len(content)
                result.addfile(info, io.BytesIO(content))
                manifest['files'][name] = record
        for entry in lock['rust']:
            path = fetch_file(entry, cache)
            base = entry['filename'][:-7]
            inner = {'rustc': 'rustc', 'cargo': 'cargo', 'rust-std': 'rust-std-riscv64gc-unknown-linux-musl',
                     'rust-analyzer': 'rust-analyzer-preview', 'rust-src': 'rust-src'}[entry['component']]
            prefix = base + '/' + inner + '/'
            with tarfile.open(path) as source:
                for member in source:
                    safe_name(member.name)
                    if member.name in [base + '/LICENSE-MIT', base + '/LICENSE-APACHE', base + '/COPYRIGHT'] and member.isfile():
                        add('usr/share/licenses/rust/' + entry['component'] + '/' + member.name.split('/')[-1], source.extractfile(member).read())
                    if not member.name.startswith(prefix) or member.isdir():
                        continue
                    name = member.name[len(prefix):]
                    if name.startswith('share/doc/') and member.isfile() and (
                            'licenses' in PurePosixPath(name).parts or PurePosixPath(name).name.startswith(('COPYRIGHT', 'LICENSE'))):
                        add('usr/share/licenses/rust/' + entry['component'] + '/' + name, source.extractfile(member).read())
                        continue
                    if name == 'manifest.in' or name.startswith(('share/doc', 'share/man', 'share/zsh', 'etc/', 'libexec/cargo-credential')):
                        continue
                    if member.issym():
                        add('usr/local/' + name, mode=member.mode, link=member.linkname)
                    elif member.isfile() or member.islnk():
                        add('usr/local/' + name, source.extractfile(member).read(), member.mode)
                    else:
                        raise ValueError('unsupported Rust member type')
        for entry in lock['alpine']:
            path = fetch_file(entry, cache)
            with tarfile.open(path, 'r:gz', ignore_zeros=True) as source:
                for member in source:
                    if member.name == '.PKGINFO':
                        manifest['package_metadata'][entry['filename']] = source.extractfile(member).read().decode()
                    if member.name.startswith('.') or member.isdir():
                        continue
                    name = safe_name(member.name)
                    if entry['name'] == 'musl':
                        manifest['skipped_runtime'].append(name)
                        continue
                    if member.issym():
                        add(name, mode=member.mode, link=member.linkname)
                    elif member.isfile() or member.islnk():
                        add(name, source.extractfile(member).read(), member.mode)
                        if member.islnk():
                            manifest['files'][name]['package_hardlink'] = safe_name(member.linkname)
                    else:
                        raise ValueError('unsupported APK member type')
        manifest['rust_rpath_aliases'] = rust_rpath_aliases(manifest['files'])
        for link_name, link_target in manifest['rust_rpath_aliases'].items():
            add(link_name, link=link_target)
        for command in COMMANDS:
            if COMMANDS[command] not in manifest['files']:
                raise ValueError(f'missing command {command}')
            add('wrappers/' + command, wrapper(command), 0o755)
        add('usr/share/licenses/tools/inputs.json', json.dumps(lock, indent=2).encode())
        add('usr/share/licenses/tools/APK-METADATA.json', json.dumps(manifest['package_metadata'], indent=2).encode())
        validate_manifest(manifest)
    target.with_suffix('.partial').replace(target)
    manifest['archive'] = {'bytes': target.stat().st_size, 'sha256': file_sha256(target)}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return target, manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--cache', type=Path, required=True)
    args = parser.parse_args()
    path, manifest = pack(args.out, args.cache)
    print(json.dumps({'archive': str(path), 'bytes': manifest['archive']['bytes'],
                      'payload_bytes': manifest['payload_bytes'], 'files': len(manifest['files'])}, indent=2))
