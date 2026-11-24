#!/usr/bin/env python3
"""Verify the explicit font bundle ignores optional source-directory assets."""
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import struct
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value


def entries(path):
    data = path.read_bytes()
    assert data[:4] == b'LBR1'
    offset = 8
    result = {}
    for _ in range(struct.unpack_from('<I', data, 4)[0]):
        length, directory, size = struct.unpack_from('<IIQ', data, offset)
        offset += 16
        name = data[offset:offset + length].decode()
        offset += length
        assert name not in result
        result[name] = (directory, hashlib.sha256(data[offset:offset + size]).hexdigest())
        offset += size
    assert offset == len(data)
    return result


def main():
    packer = module('font_bundle_pack', HERE / 'pack.py')
    upstream = module('font_bundle_upstream', ROOT / 'prepare.py').prepare()
    selected = packer.fonts.resolve()
    with tempfile.TemporaryDirectory(prefix='font-check-', dir=ROOT / 'target') as temporary:
        temporary = Path(temporary)
        local = temporary / 'local'
        local.mkdir()
        for name in packer.fonts.inventory()['local']:
            shutil.copyfile(selected[name], local / name)
        first = packer.pack(upstream / 'Base/res', temporary / 'clean', font_paths=packer.fonts.resolve(local))
        # Neither a downloaded-source cache nor additional loose fonts/licenses
        # may silently change the versioned browser font inventory.
        (local / 'cjk').mkdir()
        for name in packer.fonts.inventory()['download']:
            (local / 'cjk' / name).write_bytes(b'optional source asset, intentionally wrong')
            (local / name).write_bytes(b'loose source asset, intentionally wrong')
        (local / 'Unlisted.ttf').write_bytes(b'not a font')
        (local / 'Unlisted.txt').write_bytes(b'not part of the inventory')
        second = packer.pack(upstream / 'Base/res', temporary / 'populated', font_paths=packer.fonts.resolve(local))
        assert first.read_bytes() == second.read_bytes()
        packed = entries(first)
        for name, path in selected.items():
            assert packed['fonts/' + name] == (0, packer.fonts.digest(path)), name
        assert not any('Unlisted' in name or name.startswith('fonts/cjk/') for name in packed)
        licenses = [name for name in selected if name.endswith('.txt')]
        assert len(licenses) == 5
        (local / licenses[0]).unlink()
        try:
            packer.fonts.resolve(local)
        except ValueError:
            pass
        else:
            raise AssertionError('missing required font license was accepted')
        corrupt = temporary / 'corrupt-cache'
        corrupt.mkdir()
        (corrupt / packer.fonts.inventory()['download'][0]).write_bytes(b'corrupt cached font')
        try:
            packer.fonts.resolve(cache=corrupt)
        except ValueError as error:
            assert 'digest mismatch' in str(error)
        else:
            raise AssertionError('corrupt pinned font was accepted')
        print(json.dumps({
            'passed': True,
            'bundle_sha256': packer.fonts.digest(first),
            'bundle_bytes': first.stat().st_size,
            'resource_entries': len(packed),
            'font_inventory_sha256': packer.fonts.digest(HERE / 'fonts.json'),
            'font_and_license_sha256': {name: packer.fonts.digest(path) for name, path in selected.items()},
            'checks': ['optional source files do not change bundle bytes',
                       'all explicit fonts and five license files match bundle entries',
                       'both CJK font digests match existing fetch.sh pins',
                       'missing required license and corrupt cached font rejected'],
        }, indent=2))


if __name__ == '__main__':
    main()
