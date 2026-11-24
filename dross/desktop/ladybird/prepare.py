#!/usr/bin/env python3
"""Fetch and verify the pinned Ladybird source; keep generated code elsewhere."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path, PurePosixPath
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
PIN = json.loads((HERE / 'upstream.json').read_text())
_spec = importlib.util.spec_from_file_location('ladybird_dependencies', HERE / 'dependencies.py')
_dependencies = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_dependencies)


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def prepare(out=None, archive=None):
    out = Path(out or HERE / 'target/upstream').resolve()
    archive = Path(archive or HERE / 'target/ladybird.tar.gz').resolve()
    _dependencies.fetch(PIN.get('archive_url'), archive, PIN['archive_sha256'])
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
