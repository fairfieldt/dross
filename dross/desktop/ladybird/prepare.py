#!/usr/bin/env python3
"""Fetch and verify the pinned Ladybird source; keep generated code elsewhere."""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import shutil
import tarfile
import tempfile
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
PIN = json.loads((HERE / 'upstream.json').read_text())


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def prepare(out=None, archive=None):
    out = Path(out or HERE / 'target/upstream').resolve()
    archive = Path(archive or HERE / 'target/ladybird.tar.gz').resolve()
    archive.parent.mkdir(parents=True, exist_ok=True)
    if not archive.exists():
        with tempfile.NamedTemporaryFile(dir=archive.parent, delete=False) as download:
            temporary = Path(download.name)
            try:
                with urlopen(PIN['archive_url'], timeout=120) as response:
                    shutil.copyfileobj(response, download)
                download.close()
                if digest(temporary) != PIN['archive_sha256']:
                    raise ValueError('Ladybird archive checksum mismatch')
                temporary.replace(archive)
            finally:
                temporary.unlink(missing_ok=True)
    if digest(archive) != PIN['archive_sha256']:
        raise ValueError('Ladybird archive checksum mismatch')
    prefix = 'ladybird-' + PIN['revision']
    out.parent.mkdir(parents=True, exist_ok=True)
    # A cached source must still match the authenticated archive, including links.
    # No marker file can authorize changes to previously fetched source.
    with tarfile.open(archive) as packed:
        members = packed.getmembers()
        for member in members:
            path = PurePosixPath(member.name)
            if path.is_absolute() or '..' in path.parts or path.parts[0] != prefix:
                raise ValueError(f'Unsafe archive path: {member.name}')
        if out.exists():
            expected = set()
            for member in members:
                relative = PurePosixPath(member.name).relative_to(prefix)
                if str(relative) == '.':
                    continue
                expected.add(str(relative))
                path = out / relative
                if member.issym():
                    valid = path.is_symlink() and str(path.readlink()) == member.linkname
                elif member.isdir():
                    valid = path.is_dir() and not path.is_symlink()
                elif member.isfile():
                    with packed.extractfile(member) as stream:
                        wanted = hashlib.file_digest(stream, 'sha256').hexdigest()
                    valid = path.is_file() and not path.is_symlink() and digest(path) == wanted
                else:
                    raise ValueError(f'Unsupported archive member: {member.name}')
                if not valid:
                    raise ValueError(f'Changed source: {path}; use a fresh output directory')
            actual = {str(path.relative_to(out)) for path in out.rglob('*')}
            if actual != expected:
                raise ValueError('Unexpected files in cached Ladybird source; use a fresh output directory')
        else:
            with tempfile.TemporaryDirectory(dir=out.parent) as staging:
                packed.extractall(staging, filter='data')
                (Path(staging) / prefix).rename(out)
    return out


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path)
    parser.add_argument('--archive', type=Path)
    args = parser.parse_args()
    print(prepare(args.out, args.archive))
