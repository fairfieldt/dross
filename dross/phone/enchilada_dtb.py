#!/usr/bin/env python3
"""Add the verified OnePlus 6 framebuffer and mainline reservations to its stock DTB.

Keep stock's IDs, symbols and phandles so the installed stock DTBO still applies.
Inputs used for bring-up: results/oneplus-6/boot-20261111/.
"""
import argparse
from pathlib import Path
import struct
import fdt

FRAMEBUFFER, WIDTH, HEIGHT, STRIDE = 0x9d400000, 1080, 2280, 4320


def adapt(stock, mainline):
    if b'oneplus,enchilada' not in mainline.root.props.get('compatible', b'').split(b'\0'):
        raise ValueError('mainline input must be an enchilada tree')
    reserved = stock.find('/reserved-memory')
    other = mainline.find('/reserved-memory')
    if reserved is None or other is None:
        raise ValueError('missing reserved-memory')
    for parent in (reserved, other):
        if parent.cells('#address-cells') != (2,) or parent.cells('#size-cells') != (2,):
            raise ValueError('reserved-memory must use two address and size cells')
    frame = next((n for n in reserved.children if n.props.get('reg') ==
                  struct.pack('>QQ', FRAMEBUFFER, 0x2400000)), None)
    if frame is None:
        raise ValueError('stock framebuffer reservation does not match this handset')
    # The console gets its own uncached mapping; avoid a cacheable direct-map alias.
    frame.set('no-map', b'')
    for node in other.children:
        if 'reg' not in node.props:
            continue
        same = next((n for n in reserved.children if n.props.get('reg') == node.props['reg']), None)
        if same is not None:
            if 'no-map' in node.props:
                same.set('no-map', b'')
            continue
        added = fdt.Node('mainline-' + node.name)
        added.set('reg', node.props['reg'])
        if 'no-map' in node.props:
            added.set('no-map', b'')
        reserved.children.append(added)
    if sum('no-map' in n.props for n in reserved.children) > 64:
        raise ValueError('too many no-map regions for the kernel')
    chosen = stock.find('/chosen')
    if chosen is None:
        chosen = fdt.Node('chosen')
        stock.root.children.append(chosen)
    for name in ('bootargs', 'stdout-path', 'rng-seed', 'kaslr-seed',
                 'linux,initrd-start', 'linux,initrd-end'):
        chosen.props.pop(name, None)
    chosen.set('#address-cells', struct.pack('>I', 2))
    chosen.set('#size-cells', struct.pack('>I', 2))
    chosen.set('ranges', b'')
    if chosen.child('framebuffer') is not None:
        raise ValueError('stock chosen already has a framebuffer')
    fb = fdt.Node('framebuffer@9d400000')
    fb.set('compatible', b'simple-framebuffer\0')
    fb.set('reg', struct.pack('>QQ', FRAMEBUFFER, STRIDE * HEIGHT))
    for name, value in (('width', WIDTH), ('height', HEIGHT), ('stride', STRIDE)):
        fb.set(name, struct.pack('>I', value))
    fb.set('format', b'a8r8g8b8\0')
    fb.set('status', b'okay\0')
    chosen.children.append(fb)
    return stock


def main():
    p = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    p.add_argument('--stock', type=Path, required=True)
    p.add_argument('--mainline', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    result = adapt(fdt.parse(a.stock.read_bytes()), fdt.parse(a.mainline.read_bytes())).pack()
    a.out.parent.mkdir(parents=True, exist_ok=True)
    a.out.write_bytes(result)
    print(a.out)


if __name__ == '__main__':
    main()
