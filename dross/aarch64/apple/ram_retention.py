#!/usr/bin/env python3
"""Which of hallow's RAM keeps its contents through a reset, seen from the installed m1n1 proxy.

For a pstore-style kernel log. `cycle` writes a seeded pattern through the proxy (a 4 KiB block every 64 MiB of the
RAM iBoot gives the OS, above the proxy's own heap, plus one 1 MiB block at --candidate), cleans it to the point of
coherency, resets the machine, waits for the installed proxy and reads everything back.

  watchdog  the T8112 watchdog with a short alarm, as m1n1's wdt_reboot and Dross's kernel reset/panic path do
  smc       MBSE=rest then MBSE=phra through the SMC, as Linux's macsmc-reboot and Dross's `reboot powersystem` do

No Dross boot, disk, NVRAM or boot policy is touched. The proxy's own setup clears the PMU panic counter at each
connection. Run inside a hallow lease from this Mac, e.g.
  target/apple-m2/venv/bin/python dross/aarch64/apple/ram_retention.py cycle --ticket ID --reset watchdog \\
      --out ../results/pstore/watchdog-1
(`write` and `read` are the halves `cycle` runs under `gpuq run`.)
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from m1n1_installed import installed_proxy  # noqa: E402

PORT = '/dev/cu.usbmodemRP40JV9R5W1'
STEP = 64 << 20
BLOCK = 4096
MARGIN = 64 << 20  # kept clear above the proxy heap and below the top of OS RAM (m1n1's top-of-memory allocations)
CANDIDATE = 0x980000000
CANDIDATE_BYTES = 1 << 20
WDT = 0x23d2b0000


def pattern(seed, addr, size):
    out = bytearray()
    i = 0
    while len(out) < size:
        out += hashlib.sha256(seed + addr.to_bytes(8, 'little') + i.to_bytes(8, 'little')).digest()
        i += 1
    return bytes(out[:size])


def connect(tools):
    os.environ['LLDDIR'] = json.loads((tools / 'host-tools.json').read_text())['proxy_linker_dir']
    sys.path.insert(0, str(tools / 'vendor/m1n1/proxyclient'))
    from m1n1 import setup  # clears the PMU panic counter
    if setup.p.get_chipid() != 0x8112:
        raise SystemExit('not T8112')
    return setup


def layout(s):
    ba = s.u.ba
    return {'phys_base': ba.phys_base, 'mem_size': ba.mem_size, 'top_of_kernel_data': ba.top_of_kernel_data,
            'os_ram_end': ba.phys_base + ba.mem_size, 'm1n1_base': s.u.base,
            'proxy_heap': [s.u.heap_base, s.u.heap_top]}


def blocks(lay):
    lo = (lay['proxy_heap'][1] + MARGIN + STEP - 1) // STEP * STEP
    hi = lay['os_ram_end'] - MARGIN
    out = [(a, BLOCK) for a in range(lo, hi, STEP) if not CANDIDATE - BLOCK < a < CANDIDATE + CANDIDATE_BYTES]
    if not (lo <= CANDIDATE and CANDIDATE + CANDIDATE_BYTES <= hi):
        raise SystemExit(f'candidate {CANDIDATE:#x} outside the writable range {lo:#x}..{hi:#x}')
    return sorted(out + [(CANDIDATE, CANDIDATE_BYTES)])


def write(args):
    s = connect(args.tools)
    lay = layout(s)
    seed = os.urandom(16)
    todo = blocks(lay)
    for addr, size in todo:
        s.iface.writemem(addr, pattern(seed, addr, size))
        s.p.dc_civac(addr, size)
    bad = [a for a, n in todo if s.iface.readmem(a, n) != pattern(seed, a, n)]
    manifest = {'reset': args.reset, 'seed': seed.hex(), 'layout': lay, 'blocks': [[a, n] for a, n in todo],
                'write_check_failures': bad, 'written_utc': time.time()}
    (args.out / 'write.json').write_text(json.dumps(manifest, indent=1) + '\n')
    print(f'wrote {len(todo)} blocks ({sum(n for _, n in todo)} bytes) {todo[0][0]:#x}..{todo[-1][0]:#x}, '
          f'readback failures {len(bad)}; layout {json.dumps(lay)}', flush=True)
    if bad:
        raise SystemExit('write check failed; no reset')
    from m1n1.hw.pmu import PMU
    PMU(s.u).reset_panic_counter()
    if args.reset == 'watchdog':
        if s.p.read32(WDT + 0x1c) != 0:
            raise SystemExit('watchdog already armed; no reset')
        print('reset: watchdog', flush=True)
        s.p.reboot()
    else:
        from m1n1.fw.smc import SMCClient
        smc = SMCClient(s.u, s.u.adt['arm-io/smc'].get_reg(0)[0], None)
        smc.start()
        smc.start_ep(0x20)
        ep = smc.epmap[0x20]
        ep.write32('MBSE', int.from_bytes(b'rest', 'big'))
        print('reset: smc MBSE=phra', flush=True)
        try:
            ep.write32('MBSE', int.from_bytes(b'phra', 'big'))
        except Exception as e:  # the machine may go before the reply
            print(f'after phra: {e!r}', flush=True)


def read(args):
    manifest = json.loads((args.out / 'write.json').read_text())
    s = connect(args.tools)
    lay = layout(s)
    seed = bytes.fromhex(manifest['seed'])
    rows = []
    for addr, size in manifest['blocks']:
        got = s.iface.readmem(addr, size)
        want = pattern(seed, addr, size)
        diff = sum(a != b for a, b in zip(got, want))
        bits = sum(bin(a ^ b).count('1') for a, b in zip(got, want)) if diff else 0
        rows.append({'addr': addr, 'bytes': size, 'differing_bytes': diff, 'differing_bits': bits,
                     'zero_bytes': got.count(0), 'sha256': hashlib.sha256(got).hexdigest()})
    kept = [r for r in rows if r['differing_bytes'] == 0]
    result = {'reset': manifest['reset'], 'layout_after': lay, 'layout_before': manifest['layout'],
              'blocks': len(rows), 'intact': len(kept), 'rows': rows}
    (args.out / 'read.json').write_text(json.dumps(result, indent=1) + '\n')
    print(f"reset={manifest['reset']}: {len(kept)}/{len(rows)} blocks intact; layout after {json.dumps(lay)}")
    for r in rows:
        if r['differing_bytes'] or r['bytes'] > BLOCK:
            print(f"  {r['addr']:#x} {r['bytes']} B: {r['differing_bytes']} bytes / {r['differing_bits']} bits differ, "
                  f"{r['zero_bytes']} zero bytes")


def ports():
    from serial.tools import list_ports
    return [(p.device, p.description) for p in list_ports.comports() if p.vid == 0x1209]


def cycle(args):
    if args.out.exists():
        raise SystemExit(f'{args.out} exists')
    args.out.mkdir(parents=True)
    if not any(d == PORT and installed_proxy(n) for d, n in ports()):
        raise SystemExit(f'installed proxy not on {PORT}: {ports()}')
    me = [sys.executable, '-u', __file__]
    common = ['--tools', str(args.tools), '--out', str(args.out)]
    env = dict(os.environ, M1N1DEVICE=PORT)
    run = ['gpuq', '--on', 'hallow', 'run', str(args.ticket), '--']
    with (args.out / 'write.log').open('w') as log:
        try:
            subprocess.run(run + me + ['write', '--reset', args.reset] + common, env=env, stdout=log,
                           stderr=subprocess.STDOUT, timeout=120)
        except subprocess.TimeoutExpired:
            print('write step timed out after 120 s', file=log)
    sent = time.monotonic()
    print((args.out / 'write.log').read_text(), flush=True)
    gone = back = None
    while time.monotonic() < sent + 240:
        here = any(d == PORT and installed_proxy(n) for d, n in ports())
        if gone is None and not here:
            gone = time.monotonic() - sent
        elif gone is not None and here:
            back = time.monotonic() - sent
            break
        time.sleep(0.5)
    timing = {'port_gone_s': gone, 'proxy_back_s': back, 'ports': ports()}
    (args.out / 'timing.json').write_text(json.dumps(timing) + '\n')
    print(f'timing {timing}', flush=True)
    if back is None:
        raise SystemExit('installed proxy did not return')
    time.sleep(3)
    with (args.out / 'read.log').open('w') as log:
        subprocess.run(run + me + ['read'] + common, env=env, stdout=log, stderr=subprocess.STDOUT,
                       timeout=180, check=False)
    print((args.out / 'read.log').read_text(), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('step', choices=['cycle', 'write', 'read'])
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--reset', choices=['watchdog', 'smc'], default='watchdog')
    parser.add_argument('--ticket', type=int)
    args = parser.parse_args()
    args.tools, args.out = args.tools.resolve(), args.out.resolve()
    if args.step == 'cycle' and args.ticket is None:
        parser.error('cycle needs --ticket')
    {'cycle': cycle, 'write': write, 'read': read}[args.step](args)


if __name__ == '__main__':
    main()
