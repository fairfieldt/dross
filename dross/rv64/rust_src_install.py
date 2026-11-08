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


def extract_sources(archive, stage, files):
    """One gzip pass into an exclusive stage; validate every directory we open."""
    directory_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    descriptors = [os.open(stage, directory_flags)]
    parents = []
    names = set()
    started = time.monotonic()
    try:
        if stat.S_IMODE(os.fstat(descriptors[0]).st_mode) != 0o700:
            raise ValueError('source stage is not private')
        with tarfile.open(archive, 'r|gz') as source:
            for member in source:
                relative = PurePosixPath(member.name)
                expected = files.get(member.name)
                if (relative.is_absolute() or '..' in relative.parts or not relative.parts
                        or str(relative) != member.name or member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE)
                        or member.name in names or expected is None or member.size != expected['bytes']):
                    raise ValueError('invalid source archive member')
                wanted = list(relative.parts[:-1])
                common = 0
                while common < min(len(parents), len(wanted)) and parents[common] == wanted[common]:
                    common += 1
                while len(parents) > common:
                    parents.pop()
                    os.close(descriptors.pop())
                for part in wanted[common:]:
                    try:
                        os.mkdir(part, mode=0o755, dir_fd=descriptors[-1])
                    except FileExistsError:
                        pass
                    # O_DIRECTORY and O_NOFOLLOW reject files and symlink parents.
                    descriptors.append(os.open(part, directory_flags, dir_fd=descriptors[-1]))
                    parents.append(part)
                flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
                output = os.open(relative.name, flags, 0o644, dir_fd=descriptors[-1])
                checksum = hashlib.sha256()
                written = 0
                with os.fdopen(output, 'wb') as target, source.extractfile(member) as content:
                    while chunk := content.read(256 << 10):
                        target.write(chunk)
                        checksum.update(chunk)
                        written += len(chunk)
                if written != expected['bytes'] or checksum.hexdigest() != expected['sha256']:
                    raise ValueError('source member checksum differs: ' + member.name)
                names.add(member.name)
                if len(names) % 512 == 0 or len(names) == len(files):
                    print('rust-src: extracted {} files in {:.3f} s'.format(len(names), time.monotonic() - started), flush=True)
        if names != set(files):
            raise ValueError('source inventory differs')
    finally:
        for descriptor in reversed(descriptors):
            os.close(descriptor)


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
        extract_sources(archive, stage, spec['files'])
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
