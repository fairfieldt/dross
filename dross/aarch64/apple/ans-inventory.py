#!/usr/bin/env python3
"""Root-only bounded ANS ADT/boot metadata collector; never run by CPU tests.

Uses the installed m1n1 proxy under Root's controller lease. Reads bootargs and
bounded ADT RAM only. No device register reads, mailbox consume/ACK, PMGR/reset,
firmware initialization, queue publication, DMA or SSD command. Output is an
inherited metadata observation, never permission to reclaim firmware memory.
"""
import argparse
from collections.abc import Mapping
from datetime import datetime, timezone
import hashlib
import json
import math
import signal
from pathlib import Path
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'


def describe(value, depth=0):
    if value is None or isinstance(value, (str, bool, int)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else repr(value)
    if isinstance(value, bytes):
        result = {'bytes': len(value), 'sha256': hashlib.sha256(value).hexdigest()}
        text = value.rstrip(b'\0')
        if text and len(text) <= 512 and all(32 <= byte < 127 for byte in text):
            result['text'] = text.decode('ascii')
        if len(value) <= 128:
            result['hex'] = value.hex()
        return result
    if depth >= 6:
        return {'type': type(value).__name__}
    if isinstance(value, Mapping):
        return {str(key): describe(item, depth + 1) for key, item in value.items()
                if not str(key).startswith('_')}
    if isinstance(value, (tuple, list)):
        items = [describe(item, depth + 1) for item in value[:128]]
        return items if len(value) <= 128 else {'count': len(value), 'first': items}
    return {'type': type(value).__name__, 'value': repr(value)[:512]}


def node_report(node, names=None):
    properties = node._properties
    result = {'path': node._path, 'properties': {
        name: describe(value) for name, value in sorted(properties.items())
        if names is None or name in names}}
    if 'reg' in properties:
        result['registers'] = [{'index': index, 'base': int(base), 'bytes': int(size)}
                               for index in range(len(node.reg))
                               for base, size in [node.get_reg(index)]]
    return result


def in_ram_span(base, size, ram_base, ram_size):
    return (0 <= ram_base < 1 << 64 and 0 < ram_size <= (1 << 64) - ram_base
            and ram_base <= base < 1 << 64 and 0 < size <= (1 << 64) - base
            and base + size <= ram_base + ram_size)


def fdt_size(header, address, ram_base, ram_size):
    if len(header) != 40 or address & 7:
        raise ValueError('Aligned complete FDT header required')
    magic, size = struct.unpack('>II', header[:8])
    if magic != 0xd00dfeed or not 40 <= size <= 2 << 20 or not in_ram_span(address, size, ram_base, ram_size):
        raise ValueError('Final FDT outside bounded firmware RAM')
    return size


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--port', required=True)
    parser.add_argument('--out', type=Path, required=True, help='new JSON file under primary results/')
    parser.add_argument('--final-fdt-address', type=lambda v: int(v, 0),
                        help='Root-known loader-final FDT RAM address; never guessed')
    args = parser.parse_args()
    out, tools = args.out.resolve(), args.tools.resolve()
    if out.exists() or out.suffix != '.json' or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a new JSON file under results/, outside target/.')
    manifest = json.loads((tools / 'host-tools.json').read_text())
    source = tools / 'vendor/m1n1'
    if manifest['m1n1_revision'] != M1N1:
        parser.error('Unexpected host-tools revision.')
    revision = subprocess.check_output(['git', '-C', source, 'rev-parse', 'HEAD'], text=True).strip()
    if revision != M1N1:
        parser.error('m1n1 source differs from the pinned revision.')
    subprocess.run(['git', '-C', source, 'diff', '--quiet', 'HEAD'], check=True)
    from serial.tools import list_ports
    port = next((item for item in list_ports.comports() if item.device == args.port), None)
    if (port is None or port.vid != 0x1209 or port.pid != 0x316d
            or port.description != 'm1n1 uartproxy v1.6.1'):
        parser.error('Start from the fresh installed v1.6.1 proxy on the verified port.')
    sys.path.insert(0, str(source / 'proxyclient'))
    from m1n1.adt import load_adt
    from m1n1.proxy import M1N1Proxy, UartInterface
    from m1n1.tgtypes import BootArgs_r1, BootArgs_r2, BootArgs_r3

    report = {
        'utc': datetime.now(timezone.utc).isoformat(), 'port': args.port,
        'runtime_description': port.description, 'm1n1_source': revision,
        'dross_source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dross_dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT, text=True)),
        'collector_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'scope': 'Boot arguments and selected ANS/SART ADT metadata only; no device register reads or writes.',
        'source_sha256': {name: hashlib.sha256((source / 'proxyclient' / name).read_bytes()).hexdigest()
                          for name in ['m1n1/adt.py', 'm1n1/proxy.py', 'm1n1/tgtypes.py']},
        'complete': False,
    }
    interface = None
    def expired(signum, frame):
        raise TimeoutError('30-second metadata collection deadline')
    previous_alarm = signal.signal(signal.SIGALRM, expired)
    signal.alarm(30)
    try:
        # Do not import setup or construct ProxyUtils/AGX: they change PMU, heap or GPU state.
        interface = UartInterface(args.port)
        proxy = M1N1Proxy(interface)
        chip = proxy.get_chipid()
        if chip != 0x8112:
            raise RuntimeError(f'Expected T8112, observed {chip:#x}')
        address, revision = proxy.get_bootargs_rev()
        kind = {1: BootArgs_r1, 2: BootArgs_r2, 3: BootArgs_r3}.get(revision)
        if kind is None:
            raise RuntimeError(f'Unknown boot-argument revision {revision}')
        boot = interface.readstruct(address, kind)
        boot_map_base = int(boot.phys_base)
        # m1n1 src/memory.c rounds the boot mapping base down to 4 GiB for the actual DRAM base.
        ram_base = boot_map_base & ~((1 << 32) - 1)
        ram_size = int(boot.mem_size_actual) or int(boot.mem_size) + boot_map_base - ram_base
        def in_ram(base, size):
            return in_ram_span(base, size, ram_base, ram_size)
        adt_base = (int(boot.devtree) - int(boot.virt_base) + boot_map_base) & ((1 << 64) - 1)
        adt_size = int(boot.devtree_size)
        if not 0 < adt_size <= 2 << 20 or not in_ram(adt_base, adt_size):
            raise RuntimeError('ADT outside bounded firmware RAM')
        raw = interface.readmem(adt_base, adt_size)
        tree = load_adt(raw)
        if tree.getprop('model') != 'Mac14,2' or tree.getprop('target-type') != 'J413':
            raise RuntimeError('Expected J413/Mac14,2 board identity')
        report.update(chip_id=chip, bootargs_revision=revision, ram={'base': ram_base, 'bytes': ram_size},
                      boot_mapping={'base': boot_map_base, 'normal_end': boot_map_base + int(boot.mem_size)},
                      adt={'bytes': adt_size, 'sha256': hashlib.sha256(raw).hexdigest()})
        nodes = [node_report(tree, {'name', 'model', 'compatible', 'target-type'}),
                 node_report(tree['/chosen'], {'chip-id', 'board-id', 'firmware-version',
                     'system-firmware-version', 'target-type', 'os-build-version'}),
                 node_report(tree['/arm-io'], {'compatible', 'soc-generation'}),
                 node_report(tree['/arm-io/ans']), node_report(tree['/arm-io/sart-ans'])]
        report['nodes'] = nodes
        report['retention'] = 'inherited-unknown; no reclaim or owner admission'
        report['final_fdt'] = 'not captured; Root must retain loader-final FDT separately'
        if args.final_fdt_address is not None:
            address = args.final_fdt_address
            if not in_ram(address, 40) or address & 7:
                raise RuntimeError('Final FDT header outside aligned firmware RAM')
            header = interface.readmem(address, 40)
            size = fdt_size(header, address, ram_base, ram_size)
            raw_fdt = interface.readmem(address, size)
            if raw_fdt[:40] != header:
                raise RuntimeError('Final FDT changed while collecting')
            artifact = out.with_suffix('.dtb')
            artifact.parent.mkdir(parents=True, exist_ok=True)
            with artifact.open('xb') as file:
                file.write(raw_fdt)
            report['final_fdt'] = {'path': str(artifact), 'address': address,
                                   'bytes': size, 'sha256': hashlib.sha256(raw_fdt).hexdigest(),
                                   'qualification': 'RAM capture only; run offline ans-layout validator'}
        report['complete'] = True
    except Exception as error:
        report['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous_alarm)
        if interface is not None:
            interface.dev.close()
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, indent=2, allow_nan=False) + '\n')
    print(f'T8112 ANS metadata recorded: {out}')


if __name__ == '__main__':
    main()
