#!/usr/bin/env python3
"""Authenticated, reproducible source preparation for native Ladybird libraries."""
import hashlib
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request


def publish_tree(source, destination):
    """Publish complete prepared files atomically, keeping identical mtimes.

    Consumers may compile against the published include tree concurrently. Do
    not temporarily replace its native headers with unpatched upstream files.
    """
    source, destination = Path(source), Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    for path in sorted(source.rglob('*')):
        target = destination / path.relative_to(source)
        if path.is_symlink():
            if target.is_symlink() and target.readlink() == path.readlink():
                continue
            with tempfile.TemporaryDirectory(dir=target.parent) as temporary:
                link = Path(temporary) / 'link'
                link.symlink_to(path.readlink())
                link.replace(target)
        elif path.is_dir():
            target.mkdir(parents=True, exist_ok=True)
        elif not target.is_file() or target.is_symlink() or path.read_bytes() != target.read_bytes():
            with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as temporary:
                replacement = Path(temporary.name)
            try:
                shutil.copy2(path, replacement)
                replacement.replace(target)
            finally:
                replacement.unlink(missing_ok=True)
    return destination


def fetch(url, archive, checksum):
    archive = Path(archive)
    archive.parent.mkdir(parents=True, exist_ok=True)
    algorithm = 'sha512' if len(checksum) == 128 else 'sha256'
    def digest(path):
        with path.open('rb') as stream:
            return hashlib.file_digest(stream, algorithm).hexdigest()
    if not archive.exists():
        with tempfile.NamedTemporaryFile(dir=archive.parent, delete=False) as download:
            temporary = Path(download.name)
            try:
                with urllib.request.urlopen(url, timeout=120) as response:
                    shutil.copyfileobj(response, download)
                download.close()
                if digest(temporary) != checksum:
                    raise ValueError(f'{url}: checksum mismatch')
                temporary.replace(archive)
            finally:
                temporary.unlink(missing_ok=True)
    if digest(archive) != checksum:
        raise ValueError(f'{archive}: checksum mismatch')
    return archive


def unpack(archive, destination, prefix='', patches=()):
    """Recreate from verified bytes, retaining mtimes of unchanged inputs."""
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        staging = Path(temporary)
        with tarfile.open(archive) as packed:
            for member in packed.getmembers():
                if not member.name.startswith(prefix):
                    continue
                member.name = member.name[len(prefix):]
                if member.name:
                    packed.extract(member, staging, filter='data')
        for patch in patches:
            subprocess.run(['patch', '--batch', '--fuzz=0', '--no-backup-if-mismatch', '-p1', '-d', str(staging),
                            '-i', str(Path(patch).resolve())], check=True)
        for source in sorted(staging.rglob('*')):
            target = destination / source.relative_to(staging)
            if source.is_symlink():
                if target.is_symlink() and target.readlink() == source.readlink():
                    continue
                target.unlink(missing_ok=True)
                target.symlink_to(source.readlink())
            elif source.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            elif not target.is_file() or target.is_symlink() or source.read_bytes() != target.read_bytes():
                if target.is_symlink():
                    target.unlink()
                shutil.copyfile(source, target)
                shutil.copymode(source, target)
    return destination
