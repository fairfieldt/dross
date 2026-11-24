#!/usr/bin/env python3
"""Package authenticated upstream resources into a deterministic read-only bundle."""
import argparse
import importlib.util
from pathlib import Path
import struct
import sys
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]


def pack(source, destination):
    entries = {'' if path == source else path.relative_to(source).as_posix(): path
               for path in [source, *sorted(source.rglob('*'))]}
    # Upstream's test fonts lack the monospace family required by the normal
    # browser. Supply the same fonts and licenses as the Oscar desktop.
    fonts = ROOT.parent / 'fonts'
    for path in sorted(fonts.iterdir()):
        if path.suffix not in ('.ttf', '.otf', '.txt'):
            continue
        name = 'fonts/' + path.name
        if name in entries:
            raise ValueError(f'duplicate resource: {name}')
        entries[name] = path
    data = bytearray(b'LBR1' + struct.pack('<I', len(entries)))
    for name, path in sorted(entries.items()):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError(f'resource is not a regular file or directory: {path}')
        name = name.encode('utf-8')
        content = b'' if path.is_dir() else path.read_bytes()
        data += struct.pack('<IIQ', len(name), int(path.is_dir()), len(content)) + name + content
    destination.parent.mkdir(parents=True, exist_ok=True)
    if not destination.exists() or destination.read_bytes() != data:
        destination.write_bytes(data)
    return destination


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT/'target/resources/ladybird-resources')
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location('upstream', ROOT/'prepare.py')
    upstream = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(upstream)
    source = upstream.prepare()
    print(pack(source/'Base/res', args.out.resolve()))
