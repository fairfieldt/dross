#!/usr/bin/env python3
"""Fetch pinned public Mesa headers and reuse the exact accepted root's EGL/musl link inputs."""
from pathlib import Path
import hashlib
import tarfile
import urllib.request
ROOT=Path(__file__).resolve().parents[3]


def main():
    out=ROOT/'dross/target/independent-mesa';out.mkdir(parents=True,exist_ok=True)
    archive=out/'mesa-25.1.9.tar.xz'
    if not archive.exists():urllib.request.urlretrieve('https://archive.mesa3d.org/mesa-25.1.9.tar.xz',archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest()!='412df33a1bb3c785ed698555a3972118a37c458e7accf6ae53f4bb87b3db454a':raise ValueError('Mesa source mismatch')
    with tarfile.open(archive) as tar:
        for member in tar:
            if member.name.startswith('mesa-25.1.9/include/') and member.isfile():
                relative=member.name.removeprefix('mesa-25.1.9/include/')
                if '..' in Path(relative).parts:raise ValueError('invalid header path')
                dest=out/'usr/include'/relative;dest.parent.mkdir(parents=True,exist_ok=True);dest.write_bytes(tar.extractfile(member).read())
    root=ROOT/'dross/target/independent-inputs/rootfs.tar'
    if hashlib.sha256(root.read_bytes()).hexdigest()!='90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318':raise ValueError('root donor mismatch')
    with tarfile.open(root) as tar:
        for name in ('usr/lib/libEGL.so.1','lib/ld-musl-aarch64.so.1'):
            dest=out/name;dest.parent.mkdir(parents=True,exist_ok=True);dest.write_bytes(tar.extractfile(name).read())
    link=out/'usr/lib/libEGL.so'
    if not link.exists():link.symlink_to('libEGL.so.1')

if __name__=='__main__':main()
