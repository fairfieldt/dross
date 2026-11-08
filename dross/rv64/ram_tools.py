#!/usr/bin/env python3
"""Private Five candidate: immutable RAM Rust binaries, full analysis sources in an owned disk subtree."""
import argparse
import copy
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import tarfile

import fetch_tools

PREFIX = 'opt/dross-tools'
SOURCE_PREFIX = 'usr/local/lib/rustlib/src/rust/library/'
COMMANDS = dict(fetch_tools.COMMANDS)


def selected_runtime(files):
    selected = set()
    for name in files:
        if name.startswith(SOURCE_PREFIX) or name.startswith('wrappers/'):
            continue
        if name.startswith('usr/local/'):
            if '/rustlib/riscv64gc-unknown-linux-musl/bin/' in name:
                continue  # The qualified GCC link path supplies the linker.
            if name.startswith('usr/local/lib/') and '/' not in name[len('usr/local/lib/'):] and name.endswith('.so') and 'librustc_driver-' not in name:
                continue  # Build-time compiler proc-macro plugins, not runtime dependencies.
        else:
            # Keep the audited Alpine package layout, including every linker
            # script, CRT/static archive, alias, binutils tool and LTO helper.
            # Headers/docs and the C/C++ compiler frontends are outside this
            # Rust-project profile; do not infer link inputs from ELF alone.
            parts = PurePosixPath(name).parts
            if any(part in {'include', 'include-fixed'} for part in parts):
                continue
            if name.startswith(('usr/share/doc/', 'usr/share/man/', 'usr/share/info/')):
                continue
            if name.startswith('usr/libexec/gcc/') and PurePosixPath(name).name in {'cc1', 'cc1plus'}:
                continue
        selected.add(name)
    provided = {'libc.so', 'libc.musl-riscv64.so.1'}
    pending = list(selected)
    while pending:
        name = pending.pop()
        item = files[name]
        wanted = []
        for library in item.get('elf', {}).get('needed', []):
            if library in provided:
                continue
            # The loader opens DT_NEEDED's filename, not an arbitrary ELF with
            # that SONAME. Retain the package alias and then its link target.
            target = next((path for path in ['usr/lib/' + library, 'usr/local/lib/' + library] if path in files), None)
            if target is None:
                raise ValueError(f'missing loader dependency filename: {name}: {library}')
            wanted.append(target)
        if item.get('type') == 'link' and item['target'] != '/lib/ld-musl-riscv64.so.1':
            wanted.append(os.path.normpath(str(PurePosixPath(name).parent / item['target'])))
        for target in wanted:
            if target not in files:
                if not any(path.startswith(target + '/') for path in selected):
                    raise ValueError(f'missing selected alias directory: {name}: {target}')
            elif target not in selected:
                selected.add(target)
                pending.append(target)
    for command, path in COMMANDS.items():
        if path not in selected:
            raise ValueError('missing link/compiler command: ' + command)
    return selected


def normalized(member, name):
    member = copy.copy(member)
    member.name = name
    member.uid = member.gid = member.mtime = 0
    member.uname = member.gname = ''
    member.pax_headers = {}
    return member


def prepare(out, base_root, full_archive, full_manifest):
    out.mkdir(parents=True, exist_ok=False)
    manifest = json.loads(full_manifest.read_text())
    if fetch_tools.file_sha256(full_archive) != manifest['archive']['sha256']:
        raise ValueError('full audited tool archive differs')
    selected = selected_runtime(manifest['files'])
    upstream = next(item for item in manifest['inputs']['rust'] if item['component'] == 'rust-src')
    directory = '/disk/home/.dross-rust-' + upstream['version'] + '-' + upstream['sha256'][:12]
    library = directory + '/lib/rustlib/src/rust/library'
    spec = {'version': upstream['version'], 'upstream_sha256': upstream['sha256'], 'directory': directory,
            'library': library, 'archive': '/usr/share/dross/rust-src.tar.gz', 'files': {}}
    carrier = out / 'rust-src.tar.gz'
    with carrier.open('xb') as sink, gzip.GzipFile(filename='', fileobj=sink, mode='wb', mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode='w', format=tarfile.PAX_FORMAT) as result, tarfile.open(full_archive) as source:
            for member in source:
                name = member.name.removeprefix('tools/')
                if not name.startswith(SOURCE_PREFIX):
                    continue
                if not member.isfile():
                    raise ValueError('source carrier requires regular files')
                relative = 'lib/rustlib/src/rust/library/' + name[len(SOURCE_PREFIX):]
                item = manifest['files'][name]
                spec['files'][relative] = {key: item[key] for key in ['bytes', 'sha256']}
                result.addfile(normalized(member, relative), source.extractfile(member))
    spec['archive_sha256'] = fetch_tools.file_sha256(carrier)
    (out / 'rust-src.json').write_text(json.dumps(spec, indent=2) + '\n')
    runtime = {name: manifest['files'][name] for name in sorted(selected)}
    profile = {key: manifest[key] for key in ['architecture', 'lock_sha256', 'inputs', 'archive']}
    profile.update(layout='immutable RAM binaries and owned NVMe analysis sources', source=spec,
                   files=runtime, scope='Rust build/run and analysis; no C/C++ frontend, LLVM auxiliary tools or OS selfhosting')
    fetch_tools.DISK = '/' + PREFIX
    fetch_tools.COMMANDS = COMMANDS
    root = out / 'rootfs.tar'
    existing = set()
    hardlinks = {}
    stored_payload = 0
    with tarfile.open(root, 'w', format=tarfile.USTAR_FORMAT) as result:
        with tarfile.open(base_root) as source:
            loader = source.extractfile('lib/ld-musl-riscv64.so.1').read()
            for member in source:
                name = member.name.removeprefix('./').rstrip('/')
                if not name:
                    continue
                if name in existing:
                    raise ValueError('duplicate base root member: ' + name)
                existing.add(name)
                result.addfile(normalized(member, name), source.extractfile(member) if member.isfile() else None)
        def directory_entry(name):
            if name in ('', '.') or name in existing:
                return
            directory_entry(str(PurePosixPath(name).parent))
            info = tarfile.TarInfo(name)
            info.type, info.mode = tarfile.DIRTYPE, 0o755
            result.addfile(info)
            existing.add(name)
        def file_entry(name, data, mode=0o644):
            if name in existing:
                raise ValueError('RAM root collision: ' + name)
            directory_entry(str(PurePosixPath(name).parent))
            info = tarfile.TarInfo(name)
            info.size, info.mode = len(data), mode
            result.addfile(info, io.BytesIO(data))
            existing.add(name)
        directory_entry('disk')
        with tarfile.open(full_archive) as source:
            for member in source:
                name = member.name.removeprefix('tools/')
                if name not in selected:
                    continue
                destination = PREFIX + '/' + name
                if destination in existing:
                    raise ValueError('tool collision: ' + destination)
                directory_entry(str(PurePosixPath(destination).parent))
                target = runtime[name].get('package_hardlink')
                linked = PREFIX + '/' + target if target else ''
                # Restore only the pinned package's original hardlink identity.
                # The runtime already imports USTAR hardlinks to earlier nodes.
                if target in selected and linked in existing and len(linked.encode()) <= 100:
                    if any(runtime[name].get(key) != runtime[target].get(key) for key in ['bytes', 'sha256', 'mode']):
                        raise ValueError('package hardlink content or mode differs: ' + name)
                    info = normalized(member, destination)
                    info.type, info.size, info.linkname = tarfile.LNKTYPE, 0, linked
                    result.addfile(info)
                    hardlinks[name] = target
                else:
                    result.addfile(normalized(member, destination), source.extractfile(member) if member.isfile() else None)
                    stored_payload += member.size if member.isfile() else 0
                existing.add(destination)
        for command in COMMANDS:
            wrapper = fetch_tools.wrapper(command).decode().replace('/disk/.tmp-tools', '/tmp/dross-tools').replace('/disk/.cargo', '/tmp/dross-cargo').replace('/disk/.cache', '/tmp/dross-cache')
            wrapper = wrapper.replace('export RUST_SRC_PATH=/' + PREFIX + '/usr/local/lib/rustlib/src/rust/library', 'export RUST_SRC_PATH=' + library)
            wrapper = wrapper.replace('exec /' + PREFIX, '/bin/busybox mkdir -p "$TMPDIR" "$CARGO_HOME" "$XDG_CACHE_HOME"\nexec /' + PREFIX)
            file_entry(PREFIX + '/wrappers/' + command, wrapper.encode(), 0o755)
        file_entry('usr/share/dross/rust-src.tar.gz', carrier.read_bytes())
        file_entry('usr/share/dross/rust-src.json', json.dumps(spec, indent=2).encode())
        file_entry('usr/libexec/dross-rust-src.py', Path(__file__).with_name('rust_src_install.py').read_bytes())
        # This RAM desktop root predates development-tool libc aliases. Add
        # links to its exact existing loader; no runtime library is replaced.
        added_aliases = []
        for name in ['lib/libc.so', 'lib/libc.musl-riscv64.so.1']:
            if name not in existing:
                info = tarfile.TarInfo(name)
                info.type, info.mode, info.linkname = tarfile.SYMTYPE, 0o777, '/lib/ld-musl-riscv64.so.1'
                result.addfile(info)
                existing.add(name)
                added_aliases.append(name)
        profile['added_existing_loader_aliases'] = added_aliases
        # Use the existing loader/aliases and add only command links plus metadata.
        # configure_root inspects the already-written base entries in this tar.
        fetch_tools.configure_root(result, profile, loader)
    profile.update(runtime_hardlinks=hardlinks, runtime_stored_payload_bytes=stored_payload)
    profile.update(root_archive={'bytes': root.stat().st_size, 'sha256': fetch_tools.file_sha256(root)},
                   runtime_payload_bytes=sum(item.get('bytes', 0) for item in runtime.values()), source_carrier_bytes=carrier.stat().st_size)
    with tarfile.open(root) as archive:
        nodes = set()
        regular = 0
        for member in archive:
            nodes.add(member.name)
            nodes.update(str(p) for p in PurePosixPath(member.name).parents if str(p) != '.')
            if member.isfile():
                regular += member.size
        profile.update(root_nodes_including_parents=len(nodes), root_regular_bytes=regular)
    if profile['root_nodes_including_parents'] >= 4096:
        raise ValueError('composed RAM root leaves no room under the 4096-node runtime limit')
    (out / 'manifest.json').write_text(json.dumps(profile, indent=2) + '\n')
    print(json.dumps({key: profile[key] for key in ['root_archive', 'runtime_payload_bytes', 'source_carrier_bytes', 'root_nodes_including_parents', 'root_regular_bytes']}, indent=2))


def apply_profile(modules, audited_tools, output):
    """Compose the standard desktop modules with an audited immutable tool tree."""
    modules = dict(modules)
    if 'nvme-root' in modules or 'six-tools' in modules:
        raise ValueError('RAM tools require the existing RAM root and separate home mount')
    prepare(output, modules['rootfs.tar'], audited_tools / 'tools.tar', audited_tools / 'manifest.json')
    modules['rootfs.tar'] = output / 'rootfs.tar'
    marker = output / 'six-tools'
    marker.write_text(json.dumps({'layout': 'RAM tools with owned disk analysis sources',
                                  'profile_sha256': fetch_tools.file_sha256(output / 'manifest.json')}) + '\n')
    modules['six-tools'] = marker
    return modules


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--base-root', required=True, type=Path)
    parser.add_argument('--full-archive', required=True, type=Path)
    parser.add_argument('--full-manifest', required=True, type=Path)
    args = parser.parse_args()
    prepare(args.out, args.base_root, args.full_archive, args.full_manifest)
