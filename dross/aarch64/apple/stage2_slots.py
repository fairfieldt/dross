#!/usr/bin/env python3
"""Current and previous dross boot images on the dross-boot partition, and the rollback marker.

Layout under ROOT (the partition's mount point, /Volumes/DROSSBOOT in macOS):
  dross/boot.bin      what stage 1 loads
  dross/previous.bin  the image before it
  dross/rollback      if present, stage 1 loads previous.bin instead (m1n1 can't write, so it can't count boots)
  dross/slots.json    hashes of both, for people and tools

install NEW: copies NEW to dross/next.bin and checks it, then makes the current image previous and NEW current,
  and clears the marker. Each step is a rename within one directory, so an interruption leaves a loadable image:
  stage 1 also falls back to previous.bin when boot.bin can't be opened.
rollback: sets the marker. clear: removes it. status: prints slots.json and the marker.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import time


def sha(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as file:
        for chunk in iter(lambda: file.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def sync_dir(path):
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def record(dross):
    slots = {name: sha(dross / f'{name}.bin') for name in ('boot', 'previous') if (dross / f'{name}.bin').exists()}
    slots['rollback'] = (dross / 'rollback').exists()
    slots['updated'] = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
    (dross / 'slots.json').write_text(json.dumps(slots, indent=2) + '\n')
    sync_dir(dross)
    return slots


def install(root, image):
    dross = root / 'dross'
    dross.mkdir(exist_ok=True)
    expected = sha(image)
    nxt = dross / 'next.bin'
    with open(image, 'rb') as src, open(nxt, 'wb') as dst:
        shutil.copyfileobj(src, dst, 1 << 20)
        dst.flush()
        os.fsync(dst.fileno())
    if sha(nxt) != expected:
        nxt.unlink()
        raise SystemExit('copy of the new image differs; nothing changed')
    if (dross / 'boot.bin').exists():
        os.replace(dross / 'boot.bin', dross / 'previous.bin')
        sync_dir(dross)
    os.replace(nxt, dross / 'boot.bin')
    (dross / 'rollback').unlink(missing_ok=True)
    return record(dross)


def rollback(root):
    dross = root / 'dross'
    if not (dross / 'previous.bin').exists():
        raise SystemExit('no previous image to roll back to')
    (dross / 'rollback').write_text('Load previous.bin. Remove this file, or install an image, to load boot.bin.\n')
    return record(dross)


def clear(root):
    (root / 'dross' / 'rollback').unlink(missing_ok=True)
    return record(root / 'dross')


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--root', type=Path, required=True)
    sub = p.add_subparsers(dest='command', required=True)
    sub.add_parser('install').add_argument('image', type=Path)
    for name in ('rollback', 'clear', 'status'):
        sub.add_parser(name)
    a = p.parse_args()
    if a.command == 'install':
        slots = install(a.root, a.image)
    elif a.command == 'rollback':
        slots = rollback(a.root)
    elif a.command == 'clear':
        slots = clear(a.root)
    else:
        slots = json.loads((a.root / 'dross/slots.json').read_text())
        slots['rollback'] = (a.root / 'dross/rollback').exists()
    print(json.dumps(slots, indent=2))


if __name__ == '__main__':
    main()
