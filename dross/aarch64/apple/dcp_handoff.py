#!/usr/bin/env python3
"""Offline DCP metadata parser and injected, bounded normal-RAM reader.

No proxy imports, port opening, device reads, writes or preparation calls.
Raw snapshots and the detailed descriptor are private. stdout is allowlisted.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import struct
import sys

MAX_TREE = 2 << 20
BOOT_SIZES = {1: 384, 2: 736, 3: 1152}
U64 = 1 << 64


class Invalid(ValueError):
    """Fixed messages only: never attach firmware values or private paths."""


def require(value, code):
    if not value:
        raise Invalid(code)


def extent(base, size):
    require(type(base) is int and type(size) is int and
            0 <= base < U64 and 0 < size <= U64 - base, 'invalid-extent')
    return base, base + size


def inside(base, size, ranges):
    lo, hi = extent(base, size)
    return any(start <= lo and hi <= end for start, end in ranges)


def ram_ranges(ranges):
    require(0 < len(ranges) <= 16, 'invalid-ram-allowlist')
    checked = sorted(extent(base, size) for base, size in ranges)
    require(all(a[1] <= b[0] for a, b in zip(checked, checked[1:])), 'overlapping-ram-allowlist')
    return checked


def boot_metadata(raw, revision, ranges):
    require(revision in BOOT_SIZES and len(raw) == BOOT_SIZES[revision], 'boot-size-or-revision')
    require(struct.unpack_from('<H', raw)[0] == revision, 'boot-revision-mismatch')
    virt, phys, memory, _top = struct.unpack_from('<4Q', raw, 8)
    actual = struct.unpack_from('<Q', raw, len(raw) - 8)[0]
    base = phys & ~0xffffffff
    length = actual or memory + phys - base
    require(inside(base, length, ranges), 'declared-ram-not-approved')
    require(memory > 0 and inside(phys, memory, [(base, base + length)]), 'boot-memory-range')
    dtvirt, size = struct.unpack_from('<QI', raw, 96)
    # No wrapping pointer subtraction: the source's VA-to-PA relationship must hold.
    require(dtvirt >= virt and 8 <= size <= MAX_TREE, 'adt-pointer-or-size')
    address = dtvirt - virt + phys
    require(inside(address, size, [(base, base + length)]), 'adt-outside-ram')
    video = struct.unpack_from('<6Q', raw, 40)
    fb, display, stride, width, height, depth = video
    # Describe only. No framebuffer read, format inference or adoption.
    framebuffer = {'base': fb, 'display': display, 'stride': stride,
                   'width': width, 'height': height, 'depth': depth,
                   'bounded_in_ram': bool(stride and height and stride <= U64 // height and
                                          fb < U64 and stride * height <= U64 - fb and
                                          inside(fb, stride * height, [(base, base + length)]))}
    return {'revision': revision, 'version': struct.unpack_from('<H', raw, 2)[0], 'ram': [base, length], 'adt': [address, size],
            'framebuffer': framebuffer}


def parse_adt(raw):
    """Raw ADT wire format from pinned adt.py; bounded before interpretation."""
    require(8 <= len(raw) <= MAX_TREE, 'adt-size')
    at, budget, nodes = 0, 32768, {}

    def take(n):
        nonlocal at
        require(0 <= n <= len(raw) - at, 'adt-truncated')
        value = raw[at:at+n]
        at += n
        return value

    def node(parent, depth):
        nonlocal at, budget
        require(depth <= 32, 'adt-depth')
        props, children = struct.unpack('<II', take(8))
        require(props <= budget and children <= budget, 'adt-count')
        budget -= props + 1
        require(budget >= 0, 'adt-budget')
        values = {}
        for _ in range(props):
            name = take(32).split(b'\0', 1)[0]
            require(name and all(32 <= b < 127 for b in name), 'adt-property-name')
            name = name.decode('ascii')
            require(name not in values, 'adt-duplicate-property')
            size, = struct.unpack('<I', take(4))
            values[name] = take(size & 0x7fffffff)
            take(-at % 4)
        name = values.get('name', b'')
        require(name.endswith(b'\0') and b'\0' not in name[:-1] and
                all(32 <= b < 127 and b != 47 for b in name[:-1]), 'adt-node-name')
        path = '/' if depth == 0 else parent.rstrip('/') + '/' + name[:-1].decode('ascii')
        require(path not in nodes, 'adt-duplicate-node')
        nodes[path] = values
        for _ in range(children):
            node(path, depth + 1)
    node('', 0)
    # Pinned m1n1 adt.py's CLI permits only an all-zero allocation suffix
    # after the complete rebuilt tree. Keep the full input/BootArgs bound;
    # do not strip zeros before parsing or trim incomplete structures.
    require(not any(raw[at:]), 'adt-trailing-data')
    return nodes


def parse_fdt(raw):
    # Reuse the repository's bounded offline FDT parser; no device imports.
    path = Path(__file__).resolve().parents[2] / 'phone/fdt.py'
    spec = importlib.util.spec_from_file_location('dcp_offline_fdt', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    require(40 <= len(raw) <= MAX_TREE, 'fdt-size')
    try:
        return module.parse(raw)
    except ValueError:
        raise Invalid('invalid-fdt') from None


def firmware_cstring_exact(value, expected):
    # firmware.c::firmware_init selects /chosen/firmware-version for OS FW;
    # detect_firmware uses strcmp. Accept its first-NUL text in the bounded
    # property, with stricter rejection of nonzero bytes after the terminator.
    if value is None:
        return False
    require(isinstance(value, bytes) and 0 < len(value) <= 256, 'firmware-string-size')
    end = value.find(b'\0')
    require(end >= 0 and not any(value[end+1:]), 'firmware-string-padding')
    return value[:end] == expected


def describe(boot, adt_raw, fdt_raw=None):
    nodes = parse_adt(adt_raw)
    require(len(adt_raw) == boot['adt'][1], 'adt-size-mismatch')
    require(nodes['/'].get('model') == b'Mac14,2\0' and
            nodes['/'].get('target-type') == b'J413\0', 'board-mismatch')
    ram_base, ram_size = boot['ram']
    ranges = [(ram_base, ram_base + ram_size)]
    candidates = [p for p in ['/arm-io/dcp', '/arm-io/dcp0'] if p in nodes]
    require(len(candidates) <= 1, 'ambiguous-internal-dcp')
    descriptor = {'schema': 1, 'kind': 'internal-dcp-handoff-evidence',
                  'ownership_open': False, 'boot': boot, 'adt_internal_dcp_present': bool(candidates),
                  'adt_vram_external_property_present': 'external' in nodes.get('/vram', {}),
                  'adt_registers': [], 'carveouts': [], 'segments': [],
                  'fdt_supplied': fdt_raw is not None, 'fdt_internal_dcp_present': False,
                  'fdt_stage': 'unattested', 'fdt_resources_resolved': False}
    if candidates:
        p = candidates[0]
        reg = nodes[p].get('reg', b'')
        require(len(reg) % 16 == 0 and len(reg) <= 16 * 32, 'dcp-reg-layout')
        # ADT parent-space registers are not necessarily physical addresses.
        descriptor['adt_registers'] = [{'parent_address': a, 'bytes': n}
                                       for a, n in struct.iter_unpack('<QQ', reg)]
        segments = nodes.get(p + '/iop-' + p.rsplit('/', 1)[1] + '-nub', {}).get('segment-ranges', b'')
        require(len(segments) % 32 == 0 and len(segments) <= 32 * 128, 'segment-layout')
        for phys, iova, remap, size, unknown in struct.iter_unpack('<QQQII', segments):
            require(inside(phys, size, ranges), 'segment-outside-ram')
            descriptor['segments'].append({'physical': phys, 'iova': iova, 'remap': remap,
                                            'bytes': size, 'unknown': unknown})
    for region in [49, 50, 57, 94, 95]:
        raw = nodes.get('/chosen/carveout-memory-map', {}).get(f'region-id-{region}')
        if raw is None:
            continue
        require(len(raw) == 16, 'carveout-layout')
        address, size = struct.unpack('<QQ', raw)
        require(inside(address, size, ranges), 'carveout-outside-ram')
        descriptor['carveouts'].append({'region_id': region, 'physical': address, 'bytes': size})
    # Never echo arbitrary ADT firmware strings, identifiers or calibration.
    descriptor['adt_os_13_5_exact'] = firmware_cstring_exact(nodes.get('/chosen', {}).get('firmware-version'), b'iBoot-8422.141.2')
    if fdt_raw is not None:
        fdt = parse_fdt(fdt_raw)
        matches = []
        def visit(node):
            compatibles = node.props.get('compatible', b'').split(b'\0')
            if b'apple,t8112-dcp' in compatibles:
                matches.append(node)
            for child in node.children:
                visit(child)
        visit(fdt.root)
        require(len(matches) <= 1, 'fdt-ambiguous-internal-dcp')
        descriptor['fdt_internal_dcp_present'] = bool(matches)
        if matches:
            selected = matches[0]
            for source, target in [('apple,firmware-version', 'firmware_version'),
                                   ('apple,firmware-compat', 'firmware_compat')]:
                value = selected.props.get(source)
                if value is not None:
                    require(len(value) in [12,16,20], 'firmware-cell-layout')
                    descriptor[target] = list(struct.unpack('>' + 'I' * (len(value)//4), value))
            # Raw numeric cells are private evidence, not resolved authority.
            descriptor['fdt_property_bytes'] = {key: len(selected.props[key]) for key in
                ['reg','reg-names','mboxes','iommus','memory-region','memory-region-names',
                 'power-domains','resets','clocks'] if key in selected.props}
    descriptor['next_step'] = ('resolve-existing-fdt-resources' if descriptor['fdt_internal_dcp_present']
                               else 'offline-typed-descriptor-enrichment')
    return descriptor


def receipt(descriptor):
    # Public output is constructed, never obtained by deleting a few private keys.
    return {key: descriptor[key] for key in ['schema','ownership_open','adt_internal_dcp_present',
            'adt_os_13_5_exact','fdt_supplied','fdt_internal_dcp_present','fdt_stage',
            'fdt_resources_resolved','next_step']}


def capture_normal_ram(readmem, bootargs_address, revision, normal_ram, prepared_fdt_address=None):
    """ROOT-owned wrapper hook. Only an injected readmem(address, bytes) is used.

    normal_ram is an independently reviewed physical-RAM allowlist, never
    derived from an unvalidated pointer. No reserved region payload is read.
    prepared_fdt_address must come from that run's verified prepare result;
    this function never calls prepare, resolves symbols or follows device regs.
    """
    ranges = ram_ranges(normal_ram)
    require(revision in BOOT_SIZES, 'unknown-boot-revision')
    def read(address, size, limit):
        require(0 < size <= limit and inside(address, size, ranges), 'read-outside-approved-ram')
        value = readmem(address, size)
        require(isinstance(value, (bytes, bytearray)) and len(value) == size, 'short-or-invalid-ram-read')
        return bytes(value)
    raw_boot = read(bootargs_address, BOOT_SIZES[revision], 1152)
    boot = boot_metadata(raw_boot, revision, ranges)
    raw_adt = read(*boot['adt'], MAX_TREE)
    raw_fdt = None
    if prepared_fdt_address is not None:
        header = read(prepared_fdt_address, 40, 40)
        magic, size = struct.unpack_from('>II', header)
        require(magic == 0xd00dfeed and 40 <= size <= MAX_TREE, 'prepared-fdt-header')
        raw_fdt = read(prepared_fdt_address, size, MAX_TREE)
        require(raw_fdt[:40] == header, 'prepared-fdt-changed')
        require(read(prepared_fdt_address, size, MAX_TREE) == raw_fdt, 'prepared-fdt-changed')
    # Metadata must be stable across the bounded capture. This is not a DMA-stop proof.
    require(read(bootargs_address, BOOT_SIZES[revision], 1152) == raw_boot, 'bootargs-changed')
    require(read(*boot['adt'], MAX_TREE) == raw_adt, 'adt-changed')
    descriptor = describe(boot, raw_adt, raw_fdt)
    descriptor['capture_addresses'] = {'bootargs': bootargs_address, 'prepared_fdt': prepared_fdt_address,
                                       'approved_normal_ram': normal_ram}
    return {'bootargs': raw_boot, 'adt': raw_adt, 'fdt': raw_fdt, 'descriptor': descriptor}


def save_private(directory, blobs, descriptor):
    require(set(blobs) <= {'bootargs','adt','fdt'}, 'invalid-blob-name')
    directory = Path(directory)
    # Caller supplies an existing trusted parent directory; no recursive mkdir,
    # no overwrite, no following a pre-existing capture-directory symlink.
    directory.mkdir(mode=0o700)
    os.chmod(directory, 0o700)
    hashes = {}
    for name, data in blobs.items():
        if data is None:
            continue
        require(name in ['bootargs','adt','fdt'], 'invalid-blob-name')
        with (directory / (name + '.bin')).open('xb') as file:
            os.fchmod(file.fileno(), 0o600)
            file.write(data)
        hashes[name] = {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
    with (directory / 'descriptor.json').open('x') as file:
        os.fchmod(file.fileno(), 0o600)
        json.dump({'descriptor': descriptor, 'private_snapshots': hashes,
                   'collector_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                   'source_manifest_sha256': hashlib.sha256(Path(__file__).with_name('dcp-handoff-sources.json').read_bytes()).hexdigest()}, file, indent=2)
        file.write('\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bootargs', type=Path, required=True)
    parser.add_argument('--adt', type=Path, required=True)
    parser.add_argument('--fdt', type=Path)
    parser.add_argument('--revision', type=int, choices=BOOT_SIZES, required=True)
    parser.add_argument('--normal-ram', type=lambda s: tuple(int(v,0) for v in s.split(':')), action='append', required=True)
    parser.add_argument('--private-out', type=Path, required=True)
    args = parser.parse_args()
    try:
        def bounded_file(path, limit):
            with path.open('rb') as file:
                data = file.read(limit + 1)
            require(len(data) <= limit, 'file-too-large')
            return data
        raw = bounded_file(args.bootargs, 1152)
        adt = bounded_file(args.adt, MAX_TREE)
        fdt = bounded_file(args.fdt, MAX_TREE) if args.fdt else None
        boot = boot_metadata(raw, args.revision, ram_ranges(args.normal_ram))
        descriptor = describe(boot, adt, fdt)
        save_private(args.private_out, {'bootargs':raw,'adt':adt,'fdt':fdt}, descriptor)
        print(json.dumps(receipt(descriptor), sort_keys=True))
    except (Invalid, ValueError, OSError):
        print('DCP metadata capture rejected; no ownership granted.', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
