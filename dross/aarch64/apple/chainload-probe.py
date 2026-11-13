#!/usr/bin/env python3
"""Time m1n1's own chainload read of a file on the internal SSD, through a RAM-loaded chainloading m1n1 proxy.

Read-only: m1n1's NVMe driver reads the GPT and the FAT file. Run after RAM-loading the chainloading m1n1 (no
payload) with chainload.py -r, under a hallow lease, with the host-tools venv Python.
Usage: chainload-probe.py --tools DIR --spec 'UUID;dross/boot.bin' --expect LOCALFILE
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--spec', required=True)
    p.add_argument('--expect', type=Path, required=True)
    p.add_argument('--port', default='/dev/cu.usbmodemRP40JV9R5W1')
    a = p.parse_args()
    manifest = json.loads((a.tools / 'host-tools.json').read_text())
    elf = a.tools / 'vendor/m1n1/build/m1n1.elf'
    nm = Path(subprocess.check_output(['brew', '--prefix', 'llvm'], text=True).strip()) / 'bin/llvm-nm'
    symbols = {w[2]: int(w[0], 16) for w in (l.split() for l in subprocess.check_output([nm, '--defined-only', elf], text=True).splitlines()) if len(w) == 3}
    # m1n1.bin starts at a non-zero ELF address, so a symbol's value is not its offset from the load base: find the
    # function's own bytes in the binary instead.
    import struct
    image, binary = elf.read_bytes(), (a.tools / 'vendor/m1n1/build/m1n1.bin').read_bytes()

    def offset(name):
        va = symbols[name]
        phoff, = struct.unpack_from('<Q', image, 0x20)
        size, count = struct.unpack_from('<HH', image, 0x36)
        for k in range(count):
            kind, _, off, start, _, filesz, _, _ = struct.unpack_from('<IIQQQQQQ', image, phoff + k * size)
            if kind == 1 and start <= va < start + filesz:
                code = image[off + va - start:off + va - start + 64]
                at = binary.find(code)
                if at < 0 or binary.find(code, at + 1) >= 0:
                    raise SystemExit(f'{name} not found once in m1n1.bin')
                return at
        raise SystemExit(f'{name} not in a loaded segment')
    sys.path.insert(0, str(a.tools / 'vendor/m1n1/proxyclient'))
    os.environ['M1N1DEVICE'] = a.port
    from m1n1.proxy import UartInterface, M1N1Proxy
    iface = UartInterface(a.port)
    proxy = M1N1Proxy(iface, debug=False)
    iface.nop()
    base = proxy.get_base()
    spec = a.spec.encode() + b'\0'
    text = proxy.malloc(len(spec))
    iface.writemem(text, spec)
    out = proxy.malloc(16)
    iface.writemem(out, bytes(16))
    if not proxy.nvme_init():
        raise SystemExit('nvme_init failed')
    iface.dev.timeout = 900
    started = time.monotonic()
    try:
        result = proxy.call(base + offset('rust_load_image'), text, out, out + 8)
    finally:
        elapsed = time.monotonic() - started
        proxy.nvme_shutdown()
    image, size = proxy.read64(out), proxy.read64(out + 8)
    expect = a.expect.read_bytes()
    report = {'result': result, 'seconds': round(elapsed, 2), 'bytes': size, 'expected_bytes': len(expect),
              'mb_per_s': round(size / elapsed / 1e6, 1) if elapsed else None}
    if result == 0 and size == len(expect):
        head = iface.readmem(image, 65536)
        tail = iface.readmem(image + size - 65536, 65536)
        report['head_matches'] = head == expect[:65536]
        report['tail_matches'] = tail == expect[-65536:]
    print(json.dumps(report))


if __name__ == '__main__':
    main()
