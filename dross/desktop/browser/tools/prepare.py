#!/usr/bin/env python3
"""Fetch the immutable Servo source and install the reference example, without resolving dependencies."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import posixpath
import shutil
import tarfile
from urllib.request import urlopen

HERE = Path(__file__).resolve().parents[1]
PIN = json.loads((HERE / 'upstream.json').read_text())
OUT = HERE / 'target'
SOURCE = OUT / 'servo'


def sha256(path):
    with path.open('rb') as stream:
        return stream_sha256(stream)


def stream_sha256(stream):
    h = hashlib.sha256()
    for block in iter(lambda: stream.read(1 << 20), b''):
        h.update(block)
    return h.hexdigest()


def normalized_export(data, pin=PIN):
    """Only Git's volatile ref-names value may differ from the accepted export."""
    canonical = pin['archive_tree']['export_content'].encode('utf-8')
    expected, lines = canonical.splitlines(keepends=True), data.splitlines(keepends=True)
    if (len(expected) != 4 or not canonical.startswith(f'node: {pin["revision"]}\n'.encode())
            or len(lines) != 4 or lines[:3] != expected[:3]
            or not lines[3].startswith(b'ref-names: ') or not lines[3].endswith(b'\n')
            or len(lines[3]) > 4096 or any(value < 32 or value > 126 for value in lines[3][11:-1])):
        raise ValueError('Servo export metadata changed outside its ref-names value')
    return canonical


def authenticate_archive(archive, pin=PIN):
    """Authenticate every member against the pinned original source tree."""
    archive = Path(archive)
    raw = {'path': str(archive), 'archive_bytes': archive.stat().st_size, 'archive_sha256': sha256(archive)}
    tree = pin['archive_tree']
    if tree['algorithm'] != 'servo-tar-members-v1':
        raise ValueError('unknown Servo archive tree algorithm')
    root = f'servo-{pin["revision"]}'
    export = f'{root}/{tree["export_path"]}'
    entries, seen, file_bytes, normalization = [], set(), 0, None
    # Read past zero blocks too: concatenated/duplicate members must not hide
    # behind an early end marker and differ from what gets extracted.
    with tarfile.open(archive, mode='r|gz', ignore_zeros=True) as packed:
        for member in packed:
            path = PurePosixPath(member.name)
            if (path.is_absolute() or '..' in path.parts or str(path) != member.name
                    or not path.parts or path.parts[0] != root):
                raise ValueError(f'unsafe Servo archive path: {member.name}')
            if member.name in seen:
                raise ValueError(f'duplicate Servo archive member: {member.name}')
            seen.add(member.name)
            if len(seen) > tree['members']:
                raise ValueError('Servo archive has added members')
            row = {'path': member.name, 'type': member.type.decode('ascii'),
                   'mode': member.mode, 'size': member.size, 'link': member.linkname}
            if member.issym():
                target = posixpath.normpath(str(path.parent / member.linkname))
                if PurePosixPath(member.linkname).is_absolute() or not target.startswith(root + '/'):
                    raise ValueError(f'unsafe Servo archive link: {member.name}')
            elif member.isfile():
                if member.size < 0 or member.size > tree['file_bytes']:
                    raise ValueError('Servo archive member exceeds its pinned content bound')
                with packed.extractfile(member) as stream:
                    if member.name == export:
                        if member.size > 4096:
                            raise ValueError('Servo export metadata exceeds its bound')
                        data = stream.read()
                        canonical = normalized_export(data, pin)
                        row.update(size=len(canonical), sha256=hashlib.sha256(canonical).hexdigest())
                        normalization = {'path': tree['export_path'], 'applied': data != canonical,
                                         'raw_bytes': len(data), 'raw_sha256': hashlib.sha256(data).hexdigest(),
                                         'canonical_sha256': row['sha256']}
                    else:
                        row['sha256'] = stream_sha256(stream)
                file_bytes += row['size']
                if file_bytes > tree['file_bytes']:
                    raise ValueError('Servo archive exceeds its pinned content bound')
            elif not member.isdir():
                raise ValueError(f'unsupported Servo archive member: {member.name}')
            entries.append(row)
    digest = hashlib.sha256()
    for row in sorted(entries, key=lambda row: row['path']):
        digest.update((json.dumps(row, sort_keys=True, separators=(',', ':'), ensure_ascii=True) + '\n').encode())
    if (digest.hexdigest() != tree['sha256'] or len(seen) != tree['members']
            or file_bytes != tree['file_bytes'] or normalization is None):
        raise ValueError('Servo archive member tree differs from the pinned source')
    if raw['archive_sha256'] != sha256(archive) or raw['archive_bytes'] != archive.stat().st_size:
        raise ValueError('Servo archive changed during authentication')
    return {**raw, 'reference_archive_sha256': pin['archive_sha256'],
            'raw_matches_reference': raw['archive_sha256'] == pin['archive_sha256'],
            'tree_algorithm': tree['algorithm'], 'tree_sha256': digest.hexdigest(),
            'members': len(seen), 'file_bytes': file_bytes, 'normalization': normalization}


def extract_archive(archive, out, verification, pin=PIN):
    """Publish the same canonical bytes from either authenticated transport."""
    with tarfile.open(archive, ignore_zeros=True) as packed:
        packed.extractall(out, filter='data')
    if verification['normalization']['applied']:
        path = out / f'servo-{pin["revision"]}' / verification['normalization']['path']
        path.write_bytes(normalized_export(path.read_bytes(), pin))
    if sha256(archive) != verification['archive_sha256']:
        raise ValueError('Servo archive changed during extraction')


def verify(source):
    hashes = json.loads((HERE / 'upstream-files.json').read_text())
    if sha256(HERE / 'engine/Cargo.lock') != hashes['Cargo.lock']:
        raise ValueError('engine/Cargo.lock must remain the complete pinned upstream lockfile')
    for name, expected in hashes.items():
        if sha256(source / name) != expected:
            raise ValueError(f'{source / name}: pinned source hash does not match; use a fresh target directory')


def verify_tree(source, archive, verification):
    """Compare cached files with the authenticated canonical archive tree."""
    expected = set()
    prefix = f'servo-{PIN["revision"]}/'
    with tarfile.open(archive, ignore_zeros=True) as packed:
        for member in packed:
            if member.isdir():
                continue
            if not member.name.startswith(prefix):
                raise ValueError(f'unexpected archive path: {member.name}')
            relative = member.name[len(prefix):]
            if '..' in Path(relative).parts or Path(relative).is_absolute():
                raise ValueError(f'unsafe archive path: {relative}')
            expected.add(relative)
            path = source / relative
            if member.issym():
                matches = path.is_symlink() and str(path.readlink()) == member.linkname
            elif member.isfile() or member.islnk():
                with packed.extractfile(member) as original:
                    expected_hash = (hashlib.sha256(normalized_export(original.read())).hexdigest()
                                     if relative == PIN['archive_tree']['export_path'] else stream_sha256(original))
                    matches = not path.is_symlink() and path.is_file() and sha256(path) == expected_hash
            else:
                matches = False
            if not matches:
                raise ValueError(f'{path}: differs from the pinned archive; use a fresh target directory')
    actual = set()
    for directory, children, files in os.walk(source):
        if Path(directory) == source:
            children[:] = [name for name in children if name != 'target']
        children[:] = [name for name in children if name != '__pycache__']
        for name in list(children):
            path = Path(directory) / name
            if path.is_symlink():
                actual.add(path.relative_to(source).as_posix())
                children.remove(name)
        actual.update((Path(directory) / name).relative_to(source).as_posix() for name in files)
    adapter_files = {'components/servo/examples/oscar_reference.rs',
                     'components/servo/examples/oscar/wake.rs'}
    unexpected = actual - expected - adapter_files
    if unexpected:
        raise ValueError(f'unexpected cached source files: {sorted(unexpected)[:5]}')
    return {**verification, 'upstream_files_checked': len(expected)}


def prepare(archive=None):
    OUT.mkdir(parents=True, exist_ok=True)
    archive = archive or OUT / 'servo.tar.gz'
    if not archive.exists():
        partial = archive.with_suffix('.part')
        with urlopen(PIN['archive_url'], timeout=60) as response, partial.open('wb') as output:
            shutil.copyfileobj(response, output)
        partial.replace(archive)
    verification = authenticate_archive(archive)
    if not SOURCE.exists():
        extract_archive(archive, OUT, verification)
        (OUT / f'servo-{PIN["revision"]}').rename(SOURCE)
    verify(SOURCE)
    verification = verify_tree(SOURCE, archive, verification)
    examples = SOURCE / 'components/servo/examples'
    shutil.copy2(HERE / 'engine/reference.rs', examples / 'oscar_reference.rs')
    (examples / 'oscar').mkdir(exist_ok=True)
    shutil.copy2(HERE / 'shell/src/wake.rs', examples / 'oscar/wake.rs')
    verification['adapter_files'] = {
        'components/servo/examples/oscar_reference.rs': sha256(HERE / 'engine/reference.rs'),
        'components/servo/examples/oscar/wake.rs': sha256(HERE / 'shell/src/wake.rs'),
    }
    (OUT / 'source-verification.json').write_text(json.dumps(verification, indent=2) + '\n')
    print(SOURCE)
    return SOURCE


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, help='Previously downloaded, hash-verified archive')
    args = parser.parse_args()
    prepare(args.archive)
