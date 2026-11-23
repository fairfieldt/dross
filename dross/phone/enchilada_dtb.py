#!/usr/bin/env python3
"""Add the OnePlus 6 or 6T framebuffer and mainline reservations to the stock DTB.

Keep stock's IDs, symbols and phandles so the installed stock DTBO still applies.
Inputs used for bring-up: results/oneplus-6/boot-20261111/.

The mainline tree names the board. Both phones' OxygenOS 11.1.2.2 boot images append the same SDM845 v2.1 tree
(SHA-256 2c01abd0...), and mainline's enchilada and fajita trees share sdm845-oneplus-common.dtsi with the same
/reserved-memory, so only the panel's height differs here; ABL applies the phone's own DTBO entry on top.
"""
import argparse
from pathlib import Path
import struct
import fdt

FRAMEBUFFER, WIDTH, STRIDE = 0x9d400000, 1080, 4320
# Scanout height by mainline board compatible. enchilada: verified on the panel (results/oneplus-6/boot-20261111/).
# fajita: the 6T XBL's DisplayDxe panel, "samsung S6E3FC2X01 cmd mode dsi panel(1080x2340 24bpp)"
# (results/oneplus-6t/firmware/abl-findings.md), not yet seen on a panel.
HEIGHTS = {'enchilada': 2280, 'fajita': 2340}
BOOT_DISPLAY = 'dross,boot-display'


def set_boot_display(chosen, value):
    """Carry the desktop profile in the DTB, outside the phone's module budget."""
    if value is None:
        chosen.props.pop(BOOT_DISPLAY, None)
    elif value in (bytes((1, 0)), bytes((1, 1))):
        chosen.set(BOOT_DISPLAY, value)
    else:
        raise ValueError('invalid boot display property')


def board(mainline):
    """'enchilada' or 'fajita', from the mainline tree's compatible."""
    compatible = mainline.root.props.get('compatible', b'').split(b'\0')
    names = [n for n in HEIGHTS if b'oneplus,' + n.encode() in compatible]
    if len(names) != 1:
        raise ValueError('mainline input must be an enchilada or fajita tree')
    return names[0]


def adapt(stock, mainline):
    height = HEIGHTS[board(mainline)]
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
    fb.set('reg', struct.pack('>QQ', FRAMEBUFFER, STRIDE * height))
    for name, value in (('width', WIDTH), ('height', height), ('stride', STRIDE)):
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
