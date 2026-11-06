#!/usr/bin/env python3
"""Report the reserved regions of mainline's fajita tree joined with stock's, and the 16 KiB trap windows QEMU needs under HVF.

Stock's map (results/oneplus-6t/firmware/abl-findings.md, an offline read, not a phone) moves some PIL regions and reserves
more. The moved regions look like the kernel's choice, but nothing proves it, so dross keeps out of both maps.
"""
import argparse
from collections import namedtuple
from pathlib import Path
import struct
import fdt

HOST_PAGE = 16 * 1024
Region = namedtuple('Region', 'name base size')
Window = namedtuple('Window', 'base end names slack')
# Stock's mba, slpi and spss, with mainline's. Mainline's cdsp and this also cover stock's larger cdsp.
STOCK_NO_MAP = [Region('stock-pil-span@96500000', 0x96500000, 0x1800000)]
# Not no-map on stock, so reading them is safe. They only stay out of the allocator.
STOCK_RESERVED = [Region('bootloader-log@9fff7000', 0x9fff7000, 0x100000), Region('param-mem@ac200000', 0xac200000, 0x100000),
                  Region('mtp-mem@ac700000', 0xac700000, 0xb00000)]


def add_stock_regions(tree):
    """Add stock's regions to /reserved-memory. Mainline's stay, since other nodes refer to them. Safe to call twice."""
    parent = tree.find('/reserved-memory')
    if parent.cells('#address-cells') != (2,) or parent.cells('#size-cells') != (2,):
        raise ValueError('expected two-cell /reserved-memory')
    for found, no_map in ((STOCK_NO_MAP, True), (STOCK_RESERVED, False)):
        for region in found:
            if not any(node.name == region.name for node in parent.children):
                node = fdt.Node(region.name)
                node.set('reg', struct.pack('>QQ', region.base, region.size))
                if no_map:
                    node.set('no-map', b'')
                parent.children.append(node)
    return tree


def _reserved(tree, no_map):
    parent = tree.find('/reserved-memory')
    if parent is None:
        return []
    address_cells, size_cells = parent.cells('#address-cells')[0], parent.cells('#size-cells')[0]
    found = []
    for node in parent.children:
        if ('no-map' in node.props) != no_map or 'reg' not in node.props:
            continue
        cells = node.cells('reg')
        for at in range(0, len(cells), address_cells + size_cells):
            value = lambda words: sum(word << (32 * i) for i, word in enumerate(reversed(words)))
            found.append(Region(node.name, value(cells[at:at + address_cells]),
                                value(cells[at + address_cells:at + address_cells + size_cells])))
    return sorted(found, key=lambda region: region.base)


def regions(tree):
    """Every no-map child of /reserved-memory that has a reg, by address. Never map these as RAM."""
    return _reserved(tree, True)


def mapped_reserved(tree):
    """Children with a reg and no no-map, by address. Keep them out of the allocator; they can be mapped and read."""
    return _reserved(tree, False)


def covered(found):
    """Bytes in at least one region, counting overlaps once. Takes them sorted by address."""
    total, last = 0, 0
    for region in found:
        total += max(0, region.base + region.size - max(region.base, last))
        last = max(last, region.base + region.size)
    return total


def scanout(tree):
    """The part of a no-map region a simple-framebuffer scans out, as a Region. It stays RAM: `ldp` to MMIO kills QEMU."""
    for node in (tree.find('/chosen') or fdt.Node('')).children:
        if node.props.get('compatible', b'').startswith(b'simple-framebuffer\0') and 'memory-region' in node.props:
            phandle = struct.pack('>I', node.cells('memory-region')[0])
            for region in tree.find('/reserved-memory').children:
                if region.props.get('phandle') == phandle:
                    size = node.cells('stride')[0] * node.cells('height')[0]
                    return Region(region.name, struct.unpack('>QQ', region.props['reg'])[0], size)
    return None


def trap_regions(tree):
    """The no-map regions, with the framebuffer's cut down to what lies past the frame, in host pages."""
    frame, found = scanout(tree), []
    for region in regions(tree):
        if frame and region.name == frame.name:
            start = (frame.base + frame.size + HOST_PAGE - 1) & ~(HOST_PAGE - 1)
            region = Region(region.name, start, region.base + region.size - start)
        found.append(region)
    return found


def windows(found):
    """Round each region out to host pages, and merge those that then overlap. Regions that only touch stay apart.

    slack is the bytes in a window that belong to no region: ordinary RAM a kernel may use, which would trip the trap.
    """
    merged = []
    for region in found:
        base = region.base & ~(HOST_PAGE - 1)
        end = (region.base + region.size + HOST_PAGE - 1) & ~(HOST_PAGE - 1)
        if merged and base < merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], end)
            merged[-1][2].append(region)
        else:
            merged.append([base, end, [region]])
    return [Window(base, end, [region.name for region in members], end - base - covered(members))
            for base, end, members in merged]


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__.split('\n', 1)[0])
    parser.add_argument('dtb', type=Path)
    parser.add_argument('--write', type=Path, metavar='DTB', help="Write the tree with stock's regions added.")
    args = parser.parse_args()
    tree = add_stock_regions(fdt.parse(args.dtb.read_bytes()))
    if args.write:
        args.write.write_bytes(tree.pack())
    mib = lambda size: size / (1024 * 1024)
    found = regions(tree)
    print(f'{len(found)} no-map regions, covering {mib(covered(found)):.2f} MiB')
    for region in found:
        print(f'  {region.base:#012x}-{region.base + region.size:#012x} {mib(region.size):9.3f} MiB  {region.name}')
    kept = mapped_reserved(tree)
    print(f'{len(kept)} more reserved without no-map: out of the allocator, safe to read')
    for region in kept:
        print(f'  {region.base:#012x}-{region.base + region.size:#012x} {mib(region.size):9.3f} MiB  {region.name}')
    trap = windows(trap_regions(tree))
    frame = scanout(tree)
    print(f'{len(trap)} trap windows at {HOST_PAGE // 1024} KiB' +
          (f', leaving the frame at {frame.base:#x} as RAM' if frame else ''))
    for window in trap:
        slack = f'  ({window.slack:#x} bytes beyond the regions)' if window.slack else ''
        print(f'  {window.base:#012x}-{window.end:#012x}  {" ".join(window.names)}{slack}')
