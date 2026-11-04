#!/usr/bin/env python3
"""Fetches Alpine's python3 and what it depends on, pinned by packages.lock, into one tar for linux/mkroot.py:
target/python/alpine-python.tar. Nothing fetched is run or unpacked on this machine.

  usage: linux/python/fetch-alpine.py [--relock]      --relock resolves the packages again and rewrites the lock"""
import hashlib, io, json, re, sys, tarfile, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
dross = here.parent.parent
out = dross / 'target/python'
lock_file = here / 'packages.lock'
MIRROR = 'https://dl-cdn.alpinelinux.org/alpine/v3.24/main/x86_64'
WANTED = ['python3', 'python3-tests']
# Provided by what the root already has.
ALREADY = {'musl'}


def get(url):
    with urllib.request.urlopen(url, timeout=120) as response:
        return response.read()


def resolve():
    """The packages WANTED needs, from Alpine's index."""
    with tarfile.open(fileobj=io.BytesIO(get(f'{MIRROR}/APKINDEX.tar.gz'))) as tar:
        index = tar.extractfile('APKINDEX').read().decode()
    packages, provides = {}, {}
    for block in index.split('\n\n'):
        fields = dict(line.split(':', 1) for line in block.splitlines() if ':' in line[:2])
        if 'P' not in fields:
            continue
        packages[fields['P']] = fields
        for item in fields.get('p', '').split():
            provides.setdefault(re.split(r'[=<>~]', item)[0], fields['P'])
    chosen, queue = set(), list(WANTED)
    while queue:
        name = re.split(r'[=<>~]', queue.pop())[0]
        if name.startswith('!'):
            continue
        name = name if name in packages else provides[name]
        if name in chosen or name in ALREADY:
            continue
        chosen.add(name)
        queue += packages[name].get('D', '').split()
    return {name: packages[name]['V'] for name in sorted(chosen)}


def main():
    out.mkdir(parents=True, exist_ok=True)
    relock = '--relock' in sys.argv
    lock = {} if relock or not lock_file.exists() else json.loads(lock_file.read_text())
    versions = {name: entry['version'] for name, entry in lock.items()} or resolve()
    new_lock = {}
    target = out / 'alpine-python.tar'
    with tarfile.open(target, 'w', format=tarfile.PAX_FORMAT) as packed:
        for name, version in versions.items():
            file = out / f'{name}-{version}.apk'
            if not file.exists():
                partial = file.with_suffix('.part')
                partial.write_bytes(get(f'{MIRROR}/{file.name}'))
                partial.replace(file)
            sha256 = hashlib.sha256(file.read_bytes()).hexdigest()
            if name in lock and lock[name]['sha256'] != sha256:
                raise SystemExit(f'checksum mismatch: {file}')
            new_lock[name] = {'version': version, 'sha256': sha256}
            # An apk is three gzip streams of tar: signature, control and the files. Only the last has real paths.
            with tarfile.open(file, 'r:gz', ignore_zeros=True) as apk:
                for member in apk:
                    if member.name.startswith('.') or member.name.startswith('/') or '..' in member.name.split('/'):
                        continue
                    data = apk.extractfile(member) if member.isfile() else None
                    # Alpine records a checksum per file in PAX headers, which mean nothing in the root.
                    member.pax_headers = {}
                    packed.addfile(member, data)
    if new_lock != lock:
        lock_file.write_text(json.dumps(new_lock, indent=1, sort_keys=True) + '\n')
    print(f'{target}: {len(new_lock)} packages')


if __name__ == '__main__':
    main()
