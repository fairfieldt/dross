#!/usr/bin/env python3
"""Prepare the pinned SQLite crate with Dross's existing capability VFS overlay."""
import hashlib, shutil, subprocess, tarfile, urllib.request
from pathlib import Path
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SHA256 = '95b4103cffefa72eb8428cb6b47d6627161e51c2739fc5e3b734584157bc642a'

def prepare():
    out = ROOT / 'target/application-deps'
    out.mkdir(parents=True, exist_ok=True)
    archive = out / 'libsqlite3-sys-0.36.0.crate'
    if not archive.exists():
        cached = ROOT / 'target/client-deps' / archive.name
        if cached.exists(): shutil.copy2(cached, archive)
        else: urllib.request.urlretrieve('https://static.crates.io/crates/libsqlite3-sys/libsqlite3-sys-0.36.0.crate', archive)
    assert hashlib.sha256(archive.read_bytes()).hexdigest() == SHA256
    patch = ROOT.parent / 'browser/engine/patches/libsqlite3-sys/10-dross-capability-vfs.patch'
    digest = hashlib.sha256(patch.read_bytes()).hexdigest()
    source = out / 'libsqlite3-sys-0.36.0'
    stamp = source / '.dross-patch'
    if not stamp.is_file() or stamp.read_text() != digest:
        if source.exists(): shutil.rmtree(source)
        with tarfile.open(archive) as package: package.extractall(out, filter='data')
        subprocess.run(['patch','-p1','--batch','-i',str(patch)], cwd=source, check=True)
        stamp.write_text(digest)
    return source

if __name__ == '__main__': print(prepare())
