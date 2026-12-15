"""Pinned downloads that keep working after upstream drops a version.

Every build input fetched from the network is pinned by SHA-256 in a lock in this tree. fetch() looks for the file
in the input store first, by hash, and only then downloads it; a download is verified and added to the store. Alpine
and other mirrors drop old package versions, so a lock that once built keeps building from the store.

The store is DROSS_INPUT_STORE, or ~/.cache/dross/inputs: one file per hash, sha256/<hash>. Only files whose hash a
lock names are ever used, so a store entry can come from anywhere (`python3 tools/pinned.py add FILE...` adds files
that are no longer upstream) without being trusted."""
import hashlib
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile
import urllib.request


def store():
    return Path(os.environ.get('DROSS_INPUT_STORE') or Path.home()/'.cache/dross/inputs')


def file_sha256(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def stored(sha256):
    return store()/'sha256'/sha256


def add(path, sha256=None):
    """Adds a file to the store under its hash and returns the stored path."""
    digest = file_sha256(path)
    if sha256 is not None and digest != sha256:
        raise ValueError(f'{path}: SHA-256 {digest}, expected {sha256}')
    target = stored(digest)
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        partial = target.with_name(f'{digest}.{os.getpid()}.partial')
        shutil.copyfile(path, partial)
        partial.replace(target)
    return target


def download(url, dest, timeout=120):
    partial = Path(f'{dest}.{os.getpid()}.partial')
    try:
        with urllib.request.urlopen(url, timeout=timeout) as response, partial.open('wb') as out:
            while chunk := response.read(1 << 20):
                out.write(chunk)
        partial.replace(dest)
    finally:
        partial.unlink(missing_ok=True)


def fetch(url, sha256, dest, size=None):
    """Puts the file with this hash at dest: from dest itself, the store, or url, in that order."""
    dest = Path(dest)
    if dest.exists() and file_sha256(dest) == sha256 and (size is None or dest.stat().st_size == size):
        return dest
    dest.parent.mkdir(parents=True, exist_ok=True)
    source = stored(sha256)
    if not source.exists():
        if url is None:
            raise ValueError(f'{dest.name}: no file with the checksum the lock pins ({sha256}), '
                             f'here or in the input store ({store()}), and no URL to fetch it from')
        try:
            download(url, dest)
        except OSError as error:
            raise SystemExit(f'{url}: {error}. The lock pins SHA-256 {sha256} and the input store '
                             f'({store()}) has no copy: add one with python3 tools/pinned.py add FILE') from None
        add(dest, sha256)
    else:
        partial = Path(f'{dest}.{os.getpid()}.partial')
        shutil.copyfile(source, partial)
        partial.replace(dest)
    digest = file_sha256(dest)
    if digest != sha256 or (size is not None and dest.stat().st_size != size):
        dest.unlink()
        raise ValueError(f'{dest.name}: SHA-256 {digest} or size differs from the lock ({sha256})')
    return dest


def source_tree(url, sha256, into, prefix, prepare=None, version=''):
    """The pinned source archive unpacked under `into`, and its top directory there (`prefix` in the archive).

    prepare(tree) changes the source before anything sees it (patches); version names that change, so another one
    gets a tree of its own. A tree appears whole or not at all, and one that is there is used again."""
    into = Path(into)
    tree = into / f'{prefix}-{sha256[:12]}{"-" + version if version else ""}'
    if tree.is_dir():
        return tree
    into.mkdir(parents=True, exist_ok=True)
    archive = fetch(url, sha256, into / f'{sha256[:12]}.tar.gz')
    with tempfile.TemporaryDirectory(dir=into) as unpacked:
        with tarfile.open(archive) as packed:
            packed.extractall(unpacked, filter='data')
        source = Path(unpacked) / prefix
        if prepare:
            prepare(source)
        try:
            source.rename(tree)
        except OSError:
            if not tree.is_dir():   # another build put it there meanwhile
                raise
    archive.unlink()
    return tree


def main(argv):
    if len(argv) < 2 or argv[0] != 'add':
        print('usage: tools/pinned.py add FILE...', file=sys.stderr)
        return 2
    for path in argv[1:]:
        print(add(path))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
