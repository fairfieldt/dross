#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Compare host Rust vectors with pinned m1n1 definitions, without opening a device.

Imports only definition modules and invokes handoff payload methods on an in-memory
register recorder. Never imports m1n1.setup, creates UAT/AGX/GFXHandoff, or connects
to the proxy. Run with m1n1's Python dependencies already installed.
"""
import argparse
from collections import Counter
from hashlib import sha256
from pathlib import Path
from types import SimpleNamespace
import sys

REVISION = "cf37927d6bf47c502136e7d2c9e61f946b0b8745"
SOURCES = {
    "proxyclient/m1n1/hw/uat.py": "4a4d0300cd3a4ed4fb3de250866993b0d1e00ec3249f93077a871e69c94f0838",
    "proxyclient/m1n1/fw/agx/handoff.py": "521398182ee4c518ce06de507fcc829d32694e1423d4cc21778e813304397260",
    "proxyclient/m1n1/fw/agx/__init__.py": "b50a733a59186e352e700b308b12194f427417e7e95bed1858072a0c66a1dbd1",
    "proxyclient/m1n1/agx/__init__.py": "a70bf9caaf37097af744e2ccbdf3b437e5118c810d0ec2d3dea2c56cbf201c65",
}


def check(actual, expected, case):
    if actual != expected:
        raise SystemExit(f"FAIL {case}: Rust {actual!r}, m1n1 {expected!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--m1n1", required=True, type=Path)
    parser.add_argument("--vectors", required=True, type=Path)
    args = parser.parse_args()
    for path, digest in SOURCES.items():
        check(sha256((args.m1n1 / path).read_bytes()).hexdigest(), digest, path)

    sys.dont_write_bytecode = True
    sys.path.insert(0, str((args.m1n1 / "proxyclient").resolve()))
    from m1n1.constructutils import Ver
    Ver.set_version_key("V", "V13_5")
    Ver.set_version_key("G", "G14")
    from m1n1.hw.uat import PTE, TTBR, UAT
    from m1n1.fw.agx import AGXASC, DoorbellMsg, EventMsg, FWCtlMsg, InitMsg
    from m1n1.fw.agx.handoff import GFXHandoff, GFXHandoffStruct, PPL_MAGIC

    check("m1n1.setup" in sys.modules, False, "no setup import")
    firmware_ep = next(number for number, cls in AGXASC.ENDPOINTS.items() if cls.__name__ == "FirmwareEP")
    doorbell_ep = next(number for number, cls in AGXASC.ENDPOINTS.items() if cls.__name__ == "DoorbellEP")
    state_range, _ = GFXHandoffStruct.lookup_name("FLUSH_STATE")
    slots = len(state_range.ranges[0])
    va_mask = UAT.PAGE_SIZE - 1
    for offset, entries, _ in UAT.LEVELS:
        va_mask |= (entries - 1) << offset

    def canonical(address):
        raw = address & va_mask
        return raw | ((~va_mask) & ((1 << 64) - 1)) if raw & (1 << UAT.L0_OFF) else raw

    constants = {
        "PAGE_BITS": UAT.PAGE_BITS,
        "PAGE_SIZE": UAT.PAGE_SIZE,
        "CONTEXTS": UAT.NUM_CONTEXTS,
        "VA_MASK": va_mask,
        "PPL_MAGIC": PPL_MAGIC,
        "FLUSH_SLOTS": slots,
    }
    for name in ["MAGIC_AP", "MAGIC_FW", "LOCK_AP", "LOCK_FW", "TURN", "CUR_CTX", "UNK2", "UNK3"]:
        constants[name] = GFXHandoffStruct.lookup_name(name)[0]
    final_offset, final_type = GFXHandoffStruct.lookup_name("UNK3")
    constants["REGION_BYTES"] = final_offset + final_type.__WIDTH__ // 8

    # Aurora pgtable.rs Prot names, also described by m1n1 PTE.access_fw/access_gpu.
    fields = {
        "FirmwareRead": (1, 0, 0),
        "FirmwareReadWrite": (1, 1, 0),
        "FirmwareReadWriteGpuRead": (1, 1, 1),
        "FirmwareGpuReadWrite": (0, 1, 1),
        "GpuRead": (2, 0, 0),
        "GpuWrite": (2, 0, 1),
        "GpuReadWrite": (2, 1, 0),
    }
    counts = Counter()
    for line_number, line in enumerate(args.vectors.read_text().splitlines(), 1):
        kind, *row = line.split("\t")
        case = f"line {line_number} ({kind})"
        counts[kind] += 1
        numbers = lambda values: [int(value, 16) for value in values]
        if kind == "constant":
            name, value = row
            check(int(value, 16), constants[name], case)
        elif kind == "va":
            address, raw, extended, *indices = numbers(row)
            check(raw, address & va_mask, case)
            check(extended, canonical(address), case)
            check(indices, [(raw >> offset) & (entries - 1) for offset, entries, _ in UAT.LEVELS], case)
        elif kind == "initdata":
            address, endpoint, word = numbers(row)
            # AGX.start() passes low 44 bits, not low 40 bits, of the canonical VA.
            check((endpoint, word), (firmware_ep, int(InitMsg(INITDATA=canonical(address) & 0xfff_ffffffff))), case)
        elif kind == "root":
            physical, context, word = numbers(row)
            check(word, int(TTBR(ASID=context, BADDR=physical >> 1, VALID=1)), case)
        elif kind == "table":
            physical, word = numbers(row)
            pte = PTE(VALID=1, TYPE=1)
            pte.set_offset(physical)
            check(word, int(pte), case)
        elif kind == "slot":
            context, lower, upper, flush = numbers(row)
            # m1n1 UAT.set_l0's pair placement; handoff offsets come from RegMap.
            check((lower, upper, flush), (context * 16, context * 16 + 8, state_range[context]), case)
        elif kind == "global-slot":
            check(int(row[0], 16), state_range[0x40], case)
        elif kind == "leaf":
            physical, name, attr, non_global, word, gpu, firmware = row
            ap, uxn, pxn = fields[name]
            pte = PTE(OS=1, UXN=uxn, PXN=pxn, AP=ap, AF=1, AttrIndex=int(attr, 16), nG=int(non_global, 16), VALID=1, TYPE=1)
            pte.set_offset(int(physical, 16))
            check(int(word, 16), int(pte), case)
            check(gpu, pte.access_gpu(), case)
            check(firmware, pte.access_fw(), case)
        elif kind == "queue":
            priority, queue_kind, endpoint, word = numbers(row)
            # AGX.init_channels: TA/3D/CL in each of four queue groups.
            channel = ((0, 1, 2), (4, 5, 6), (8, 9, 10), (12, 13, 14))[priority][queue_kind]
            check((endpoint, word), (doorbell_ep, int(DoorbellMsg(CHANNEL=channel))), case)
        elif kind == "message":
            name, endpoint, word = row
            message = {
                "kick": DoorbellMsg(CHANNEL=0x10),
                "device-control": DoorbellMsg(CHANNEL=0x11),
                "firmware-control": FWCtlMsg(),
            }[name]
            check((int(endpoint, 16), int(word, 16)), (doorbell_ep, int(message)), case)
        elif kind == "handoff":
            operation, base, size, state, address, length, serialized = row
            base, size = int(base, 16), int(size, 16)
            # Execute the actual reference method against RAM-only register recorders.
            regs = SimpleNamespace(**{name: [SimpleNamespace(val=0) for _ in range(slots)] for name in ("FLUSH_STATE", "FLUSH_ADDR", "FLUSH_SIZE")})
            owner = SimpleNamespace(reg=regs)
            method = GFXHandoff.prepare_cacheflush if operation == "flush" else GFXHandoff.prepare_unmap
            method(owner, canonical(base), size, context=0x40)
            expected = tuple(getattr(regs, name)[0x40].val for name in ("FLUSH_STATE", "FLUSH_ADDR", "FLUSH_SIZE"))
            check(tuple(numbers([state, address, length])), expected, case)
            check(serialized, b"".join(value.to_bytes(8, "little") for value in expected).hex(), case)
        else:
            raise SystemExit(f"Unknown vector type {kind!r} at line {line_number}")
    check(dict(counts), {
        "constant": 15, "va": 14, "initdata": 14, "slot": 64, "root": 192,
        "global-slot": 1, "table": 3, "leaf": 168, "queue": 12, "message": 3, "handoff": 8,
    }, "coverage")
    check("m1n1.setup" in sys.modules, False, "no setup import")
    check(int(EventMsg()), 0x42 << 48, "event encoding")
    print(f"PASS: {sum(counts.values())} Rust vectors match m1n1 {REVISION}; G14 / V13_5")
    for kind, count in sorted(counts.items()):
        print(f"  {kind}: {count}")
    print("No hardware connection, setup import, or operational driver constructor.")


if __name__ == "__main__":
    main()
