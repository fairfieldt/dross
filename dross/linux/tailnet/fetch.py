#!/usr/bin/env python3
"""Stage the pinned Linux Tailscale binaries without executing or enrolling them."""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import tarfile
import urllib.request

VERSION = '1.104.5'
# Published at https://pkgs.tailscale.com/stable/tailscale_VERSION_ARCH.tgz.sha256.
PACKAGES = {
    'x86_64': ('amd64', 62, '720cbbccbfc03d8b55df72afc19e5a72e31b0f65934700aa6fa38074d4ad7bf7'),
    'aarch64': ('arm64', 183, 'e900b0e6e25023a1e504b2c237ce2a32ea0535e006f8c1a1097a490886493b6c'),
}


def fetch(architecture, destination):
    """Return paths to tailscale/tailscaled in a private output directory."""
    name, machine, wanted = PACKAGES[architecture]
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    archive = destination / f'tailscale_{VERSION}_{name}.tgz'
    url = f'https://pkgs.tailscale.com/stable/{archive.name}'
    if not archive.exists():
        temporary = archive.with_suffix('.part')
        with urllib.request.urlopen(url, timeout=120) as response, temporary.open('wb') as out:
            while chunk := response.read(1 << 20):
                out.write(chunk)
        temporary.replace(archive)
    if hashlib.file_digest(archive.open('rb'), 'sha256').hexdigest() != wanted:
        raise ValueError(f'checksum mismatch: {archive}')
    paths, files = {}, {}
    with tarfile.open(archive) as packed:
        for program in ['tailscale', 'tailscaled']:
            data = packed.extractfile(f'tailscale_{VERSION}_{name}/{program}').read()
            if data[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<H', data, 18)[0] != machine:
                raise ValueError(f'{program}: expected a Linux {architecture} ELF')
            path = destination / program
            path.write_bytes(data)
            path.chmod(0o755)
            paths[program] = path
            files[program] = {'sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data)}
    (destination / 'manifest.json').write_text(json.dumps({
        'version': VERSION, 'architecture': architecture, 'url': url,
        'archive_sha256': wanted, 'files': files,
    }, indent=2) + '\n')
    return paths


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', required=True, choices=PACKAGES)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    for name, path in fetch(args.arch, args.out).items():
        print(f'{name}={path}')
