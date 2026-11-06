#!/usr/bin/env python3
"""Report a DTB's no-map reserved regions and the 16 KiB trap windows QEMU needs for them under HVF."""
import argparse
from collections import namedtuple
from pathlib import Path
import struct
import fdt

HOST_PAGE = 16 * 1024
Region = namedtuple('Region', 'name base size')
Window = namedtuple('Window', 'base end names slack')


def regions(tree):
    """Every no-map child of /reserved-memory that has a reg, by address. Others are allocated, or Linux's to use."""
    parent = tree.find('/reserved-memory')
    if parent is None:
        return []
    address_cells, size_cells = parent.cells('#address-cells')[0], parent.cells('#size-cells')[0]
    found = []
    for node in parent.children:
        if 'no-map' not in node.props or 'reg' not in node.props:
            continue
        cells = node.cells('reg')
        for at in range(0, len(cells), address_cells + size_cells):
            value = lambda words: sum(word << (32 * i) for i, word in enumerate(reversed(words)))
            found.append(Region(node.name, value(cells[at:at + address_cells]),
                                value(cells[at + address_cells:at + address_cells + size_cells])))
    return sorted(found, key=lambda region: region.base)


def scanout(tree):
    """The no-map region a simple-framebuffer scans out. It stays RAM: the kernel draws there, and `ldp` to MMIO kills QEMU."""
    for node in (tree.find('/chosen') or fdt.Node('')).children:
        if node.props.get('compatible', b'').startswith(b'simple-framebuffer\0') and 'memory-region' in node.props:
            phandle = node.cells('memory-region')[0]
            for region in tree.find('/reserved-memory').children:
                if region.props.get('phandle') == struct.pack('>I', phandle):
                    return region.name
    return None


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
    result = []
    for base, end, members in merged:
        covered, last = 0, base
        for region in members:
            covered += max(0, region.base + region.size - max(region.base, last))
            last = max(last, region.base + region.size)
        result.append(Window(base, end, [region.name for region in members], end - base - covered))
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('dtb', type=Path)
    tree = fdt.parse(parser.parse_args().dtb.read_bytes())
    found = regions(tree)
    print(f'{len(found)} no-map regions, {sum(region.size for region in found) / (1024 * 1024):.2f} MiB')
    for region in found:
        print(f'  {region.base:#012x}-{region.base + region.size:#012x} {region.size / (1024 * 1024):9.3f} MiB  {region.name}')
    ram = scanout(tree)
    trap = windows([region for region in found if region.name != ram])
    print(f'{len(trap)} trap windows at {HOST_PAGE // 1024} KiB' + (f', leaving {ram} as RAM for scanout' if ram else ''))
    for window in trap:
        slack = f'  ({window.slack:#x} bytes beyond the regions)' if window.slack else ''
        print(f'  {window.base:#012x}-{window.end:#012x}  {" ".join(window.names)}{slack}')
