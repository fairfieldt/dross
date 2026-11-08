#!/usr/bin/env python3
"""Prepare the pinned analysis sources in a new owned home subtree; never replace user files."""
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import stat
import tarfile
import tempfile
import time

SPEC = Path('/usr/share/dross/rust-src.json')
OWNER = '.dross-source.json'


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def verify(directory, spec):
    started = time.monotonic()
    print('rust-src: verification starting', flush=True)
    parents = {directory}
    for name in spec['files']:
        parents.update(directory / parent for parent in PurePosixPath(name).parents if str(parent) != '.')
    if any(not stat.S_ISDIR(path.lstat().st_mode) for path in parents):
        raise ValueError('source parent is not a real directory')
    print('rust-src: verified {} source directories in {:.3f} s'.format(len(parents), time.monotonic() - started), flush=True)
    for index, (name, expected) in enumerate(spec['files'].items(), 1):
        relative = PurePosixPath(name)
        if relative.is_absolute() or '..' in relative.parts:
            raise ValueError('invalid source manifest path')
        path = directory / name
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_size != expected['bytes'] or digest(path) != expected['sha256']:
            raise ValueError('pinned source differs: ' + name)
        if index % 512 == 0 or index == len(spec['files']):
            print('rust-src: verified {} files in {:.3f} s'.format(index, time.monotonic() - started), flush=True)


def main():
    started = time.monotonic()
    spec = json.loads(SPEC.read_text())
    target = Path(spec['directory'])
    if target.parent != Path('/disk/home') or not target.name.startswith('.dross-rust-'):
        raise ValueError('invalid owned source directory')
    if not stat.S_ISDIR(target.parent.lstat().st_mode):
        raise ValueError('home is not a real directory')
    identity = {key: spec[key] for key in ['version', 'upstream_sha256', 'archive_sha256']}
    print('rust-src: manifest loaded in {:.3f} s'.format(time.monotonic() - started), flush=True)
    if target.exists() or target.is_symlink():
        owner = target / OWNER
        if target.is_symlink() or not target.is_dir() or not stat.S_ISREG(owner.lstat().st_mode) or json.loads(owner.read_text()) != identity:
            raise ValueError('existing source path is not this owned package; left unchanged')
        verify(target, spec)
        action = 'reused'
    else:
        archive = Path(spec['archive'])
        if digest(archive) != spec['archive_sha256']:
            raise ValueError('source archive checksum differs')
        filesystem = os.statvfs(target.parent)
        block = filesystem.f_frsize or filesystem.f_bsize
        parents = {str(parent) for name in spec['files'] for parent in PurePosixPath(name).parents}
        needed = sum((item['bytes'] + block - 1) // block * block for item in spec['files'].values())
        # Account for directories and leave room for the first small-crate build.
        needed += len(parents) * block + (64 << 20)
        available = filesystem.f_bavail * block
        print(f'rust-src: disk available {available} bytes, source/build allowance {needed} bytes', flush=True)
        if available < needed:
            raise OSError('not enough free space; existing home files left unchanged')
        # Boot owns this mount before the launcher or input starts. An incomplete
        # stage remains for inspection; no existing path or failed stage is deleted.
        stage = Path(tempfile.mkdtemp(prefix=target.name + '.stage-', dir=target.parent))
        extraction_started = time.monotonic()
        print('rust-src: extraction starting', flush=True)
        with tarfile.open(archive, 'r:gz') as source:
            names = set()
            for member in source.getmembers():
                relative = PurePosixPath(member.name)
                if relative.is_absolute() or '..' in relative.parts or not member.isfile() or member.name in names:
                    raise ValueError('invalid source archive member')
                names.add(member.name)
            if names != set(spec['files']):
                raise ValueError('source inventory differs')
            source.extractall(stage, filter='data')
        print('rust-src: extraction complete in {:.3f} s'.format(time.monotonic() - extraction_started), flush=True)
        verify(stage, spec)
        with (stage / OWNER).open('x') as record:
            record.write(json.dumps(identity, sort_keys=True) + '\n')
            record.flush()
            os.fsync(record.fileno())
        if target.exists() or target.is_symlink():
            raise ValueError('source destination appeared; existing path and stage left unchanged')
        os.rename(stage, target)
        os.sync()
        action = 'created'
    print('rust-src: {} pinned {} files, {} bytes in {:.3f} s'.format(
        action, len(spec['files']), sum(item['bytes'] for item in spec['files'].values()),
        time.monotonic() - started), flush=True)


if __name__ == '__main__':
    main()
