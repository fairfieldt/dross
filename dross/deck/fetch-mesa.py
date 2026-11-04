#!/usr/bin/env python3
"""Fetch the pinned Alpine musl Vulkan stack; no host packages are installed."""
from pathlib import Path
import hashlib
import io
import json
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
OUT = HERE.parent / 'target/deck-mesa'


def main():
    manifest = json.loads((HERE / 'mesa-packages.json').read_text())
    cache, root = OUT / 'packages', OUT / 'rootfs'
    cache.mkdir(parents=True, exist_ok=True)
    root.mkdir(parents=True, exist_ok=True)
    for package in manifest:
        url = package['url']
        archive = cache / url.rsplit('/', 1)[1]
        if not archive.exists():
            temporary = archive.with_suffix('.download')
            urllib.request.urlretrieve(url, temporary)
            temporary.replace(archive)
        data = archive.read_bytes()
        if hashlib.sha256(data).hexdigest() != package['sha256']:
            raise SystemExit(f'Checksum mismatch: {archive}')
        # APK v2 concatenates signature, metadata and payload gzip/tar streams.
        with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz', ignore_zeros=True) as tar:
            members = [m for m in tar if m.name.startswith((
                'lib/', 'usr/lib/', 'usr/share/vulkan/',
                'usr/share/libdrm/', 'usr/share/licenses/'))]
            tar.extractall(root, members=members, filter='data')
    (OUT / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(root)


if __name__ == '__main__':
    main()
