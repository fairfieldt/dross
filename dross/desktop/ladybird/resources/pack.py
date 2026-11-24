#!/usr/bin/env python3
"""Package authenticated upstream resources into a deterministic read-only bundle."""
import argparse
import importlib.util
from pathlib import Path
import struct
import sys
import tempfile
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
_spec = importlib.util.spec_from_file_location('ladybird_font_inventory', Path(__file__).with_name('fonts.py'))
fonts = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(fonts)


def pack(source, destination, *, font_paths=None):
    entries = {'' if path == source else path.relative_to(source).as_posix(): path
               for path in [source, *sorted(source.rglob('*'))]}
    # Explicit assets include the desktop's generic-family fonts, licenses and
    # pinned CJK faces. Optional files in the source directory cannot alter it.
    for basename, path in (fonts.resolve() if font_paths is None else font_paths).items():
        name = 'fonts/' + basename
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
        with tempfile.NamedTemporaryFile(prefix=destination.name + '.', suffix='.part', dir=destination.parent, delete=False) as file:
            temporary = Path(file.name)
            file.write(data)
        try:
            temporary.replace(destination)
        finally:
            temporary.unlink(missing_ok=True)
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
