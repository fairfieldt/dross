#!/usr/bin/env python3
"""QEMU-only proof of the SDM845 private Normal-NC allocation policy.

Supply an audit-test AArch64 Image. This synthetic tree reserves ranges through all four firmware mechanisms;
it intentionally has no executable initrd. Stop after the focused kernel audit, before trying to boot that initrd.
This proves page tables and ownership on QEMU, not device DMA or a physical phone.
"""
import argparse
import os
from pathlib import Path
import selectors
import struct
import subprocess
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--image', type=Path, required=True)
p.add_argument('--work', type=Path, required=True)
p.add_argument('--log', type=Path, required=True)
p.add_argument('--accel', default='hvf')
p.add_argument('--cpu', default='host')
a = p.parse_args()
a.work.mkdir(parents=True, exist_ok=True)
a.log.parent.mkdir(parents=True, exist_ok=True)
qemu = ['qemu-system-aarch64', '-accel', a.accel, '-cpu', a.cpu, '-smp', '2', '-m', '768M', '-nic', 'none']
dtb = a.work / 'dma-nc.dtb'
subprocess.run(qemu + ['-machine', f'virt,gic-version=3,dumpdtb={dtb}', '-display', 'none'], check=True, capture_output=True)
s = subprocess.run(['dtc', '-I', 'dtb', '-O', 'dts', str(dtb)], check=True, capture_output=True, text=True).stdout
s = s.replace('compatible = "linux,dummy-virt";', 'compatible = "qcom,sdm845", "linux,dummy-virt";', 1)
s = s.replace('/ {', '/memreserve/ 0x6fc00000 0x200000;\n/ {', 1)
s = s.replace('\tchosen {', """    reserved-memory {
        #address-cells = <2>; #size-cells = <2>; ranges;
        forbidden@6fe00000 { reg = <0 0x6fe00000 0 0x200000>; no-map; };
        firmware@6fa00000 { reg = <0 0x6fa00000 0 0x200000>; };
    };
    chosen {
        linux,initrd-start = <0 0x6f800000>;
        linux,initrd-end = <0 0x6fa00000>;
""", 1)
(a.work / 'dma-nc.dts').write_text(s)
subprocess.run(['dtc', '-q', '-I', 'dts', '-O', 'dtb', '-o', str(dtb), str(a.work / 'dma-nc.dts')], check=True)
stub = a.work / 'dma-nc-stub.bin'
stub.write_bytes(struct.pack('<IIIIQQ', 0x58000080, 0x580000a1, 0xd61f0020, 0xd503201f, 0x48000000, 0x40200000))
cmd = qemu + ['-machine', 'virt,gic-version=3', '-nographic', '-monitor', 'none', '-no-reboot']
for image, address in [(a.image, 0x40200000), (dtb, 0x48000000), (stub, 0x40100000)]:
    cmd += ['-device', f'loader,file={image},addr={address:#x},force-raw=on']
cmd += ['-device', 'loader,addr=0x40100000,cpu-num=0']
# The32MiB-aligned candidate6e000000..70000000 intersects the firmware
# fixtures; the next full aligned window6c000000..6e000000 is unreserved.
required = [b'dma-nc: pool=0x6c000000 bytes=0x2000000', b'dma-nc: audit passed; private pool, no WB alias, Normal-NC NX mappings, bounded copy, retained ownership, zeroed reuse']
output = bytearray()
with subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, a.log.open('wb') as log:
    sel = selectors.DefaultSelector(); sel.register(child.stdout, selectors.EVENT_READ)
    deadline = time.monotonic() + 45
    try:
        while time.monotonic() < deadline:
            if not sel.select(.1): continue
            chunk = os.read(child.stdout.fileno(), 65536)
            if not chunk: break
            output.extend(chunk); log.write(chunk); log.flush()
            if all(v in output for v in required): break
            if b'panic on cpu' in output or b'panicked at' in output: break
    finally:
        if child.poll() is None: child.terminate()
        child.wait(timeout=5); sel.close()
print(output.decode(errors='replace'))
missing = [v.decode() for v in required if v not in output]
if missing: raise SystemExit(f'FAIL: missing {missing}; {a.log}')
print(f'PASS: QEMU {a.accel}; {a.log}')
