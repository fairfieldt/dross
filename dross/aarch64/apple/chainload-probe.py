#!/usr/bin/env python3
"""Time m1n1's own chainload read of a file on the internal SSD, through a RAM-loaded chainloading m1n1 proxy.

Read-only: m1n1's NVMe driver reads the GPT and the FAT file. Run after RAM-loading the chainloading m1n1 (no
payload) with chainload.py -r, under a hallow lease, with the host-tools venv Python.
Usage: chainload-probe.py --tools DIR --spec 'UUID;dross/boot.bin' --expect LOCALFILE [--reboot]
--reboot restarts hallow afterwards, back to the installed proxy.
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
    p.add_argument('--reboot', action='store_true')
    a = p.parse_args()
    manifest = json.loads((a.tools / 'host-tools.json').read_text())
    # Offsets from the load base, not ELF addresses (m1n1_symbols).
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from m1n1_symbols import base_offsets, symbols, file_bytes
    build = a.tools / 'vendor/m1n1/build'
    entry, _ = base_offsets(build, ['rust_load_image'])['rust_load_image']
    elf = (build / 'm1n1.elf').read_bytes()
    code = file_bytes(elf, symbols(build / 'm1n1.elf')['rust_load_image'][0], 64)
    sys.path.insert(0, str(a.tools / 'vendor/m1n1/proxyclient'))
    os.environ['M1N1DEVICE'] = a.port
    from m1n1.proxy import UartInterface, M1N1Proxy
    iface = UartInterface(a.port)
    proxy = M1N1Proxy(iface, debug=False)
    iface.nop()
    base = proxy.get_base()
    # Call only into the m1n1 these offsets came from: the function's first bytes must be what is running there.
    if iface.readmem(base + entry, 64) != code:
        raise SystemExit('the running proxy is not the m1n1 in --tools; nothing called')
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
        result = proxy.call(base + entry, text, out, out + 8)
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
    report['tools'] = str(a.tools)
    report['fastread'] = manifest.get('dross_chainload_fastread')
    print(json.dumps(report), flush=True)
    if a.reboot:
        # The request has no reply; keep the port open until it is sent and the device drops the link.
        proxy.reboot()
        iface.dev.flush()
        try:
            iface.dev.read(1)
        except Exception:
            pass
        time.sleep(3)


if __name__ == '__main__':
    main()
