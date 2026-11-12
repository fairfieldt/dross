#!/usr/bin/env python3
"""Pack the vendor bdwlan.* files named in BOARD-DATA.json into one board-data module.

Each file must match its manifest size and SHA-256; the output is their
concatenation in manifest order, as src/board_data.rs reads it. No device access.
"""
import argparse, hashlib, json
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__.split('\n')[0])
p.add_argument('--source', type=Path, required=True, help='directory holding the bdwlan.* files')
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
manifest = json.loads((Path(__file__).resolve().parents[1] / 'BOARD-DATA.json').read_text())
if a.out.exists():
    raise SystemExit(f'{a.out} exists; write a fresh bundle')
data = bytearray()
for row in manifest['files']:
    blob = (a.source / row['file']).read_bytes()
    if len(blob) != row['bytes'] or hashlib.sha256(blob).hexdigest() != row['sha256']:
        raise SystemExit(f"{row['file']} does not match BOARD-DATA.json")
    data += blob
a.out.parent.mkdir(parents=True, exist_ok=True)
a.out.write_bytes(data)
print(json.dumps({'out': str(a.out), 'files': len(manifest['files']), 'bytes': len(data),
                  'sha256': hashlib.sha256(data).hexdigest()}))
