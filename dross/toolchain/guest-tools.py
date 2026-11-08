#!/usr/bin/env python3
"""Prepare Six's pinned Linux host tools for native-application VM builds."""
import hashlib
import importlib.util
import json
from pathlib import Path
import sys
import urllib.request

DROSS = Path(__file__).resolve().parent.parent
source = DROSS / 'linux/selfhost/fetch.py'
spec = importlib.util.spec_from_file_location('selfhost_fetch', source)
fetch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetch)
fetch.out.mkdir(parents=True, exist_ok=True)
lock = json.loads(fetch.lock_file.read_text())
new_lock = dict(lock)
if not (fetch.out / 'rust.tar').exists():
    fetch.pack_rust(lock, new_lock)
if not (fetch.out / 'alpine-cc.tar').exists():
    fetch.pack_alpine(sorted(name for name in lock if name.endswith('.apk')), lock, new_lock)
name = 'alpine-minirootfs-3.24.3-x86_64.tar.gz'
archive = fetch.out / name
if not archive.exists():
    urllib.request.urlretrieve(f'https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64/{name}', archive)
if hashlib.sha256(archive.read_bytes()).hexdigest() != 'f8e1cafba9b1b283b5d30d06f9885c8d2bc161ffe9083ade8e2e157813a53407':
    raise SystemExit('Alpine root checksum mismatch')
print(fetch.out)
