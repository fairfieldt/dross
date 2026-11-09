#!/usr/bin/env python3
"""Fetch the pinned shader compiler and hosted software graphics VM dependencies."""
import hashlib
import io
import json
from pathlib import Path
import tarfile
import urllib.request
HERE = Path(__file__).resolve().parent
cache = HERE / 'target/fixture-packages'
cache.mkdir(parents=True, exist_ok=True)
with tarfile.open(cache.parent / 'fixture-packages.tar', 'w', format=tarfile.PAX_FORMAT) as packed:
    for package in json.loads((HERE / 'fixture-packages.json').read_text()):
        file = cache / package['url'].rsplit('/', 1)[1]
        if not file.exists():
            part = file.with_suffix('.part')
            urllib.request.urlretrieve(package['url'], part)
            part.replace(file)
        data = file.read_bytes()
        if hashlib.sha256(data).hexdigest() != package['sha256']:
            raise SystemExit(f'Fixture package checksum mismatch: {file.name}')
        with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz', ignore_zeros=True) as apk:
            for member in apk:
                if member.name.startswith(('.', '/')) or '..' in member.name.split('/'):
                    continue
                member.pax_headers = {}
                packed.addfile(member, apk.extractfile(member) if member.isfile() else None)
print(cache.parent / 'fixture-packages.tar')
