#!/usr/bin/env python3
"""Fetches the pinned Vulkan headers vkQuake needs (newer than any Mesa packaged here) into DIRECTORY/include.

Usage: fetch-vulkan-headers.py DIRECTORY. Does nothing if they're already there. build-musl.sh and
../gpu/build-m2.py --quake use it.
"""
import hashlib
import io
import sys
import tarfile
import urllib.request
from pathlib import Path

URL = 'https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/vulkan-sdk-1.4.341.0.tar.gz'
SHA256 = 'd73bc5036b6556b741f6985ff600ca720308c5f2850e4a43ceb498bd3de069e7'


def fetch(out):
    out = Path(out)
    if (out / 'include/vulkan/vulkan_core.h').is_file():
        return out / 'include'
    with urllib.request.urlopen(URL) as response:
        data = response.read()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise SystemExit('Vulkan-Headers archive checksum mismatch')
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as tar:
        for member in tar:
            name = member.name.split('/', 1)[-1]
            if member.isfile() and name.startswith(('include/vulkan/', 'include/vk_video/')):
                path = out / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(tar.extractfile(member).read())
    return out / 'include'


if __name__ == '__main__':
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    print(fetch(sys.argv[1]))
