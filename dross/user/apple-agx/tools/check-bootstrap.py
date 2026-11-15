#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Offline 13.5 bootstrap comparison against pinned m1n1 and Aurora sources.

No source downloads, m1n1.setup, hardware-facing constructors, or device connection.
Rust probes compile unchanged m1n1 calibration definitions and exact Aurora layout
items; no firmware initialization code is executed. Python's IO builder is invoked
with an in-memory allocator/recorder after extracting only that function via AST.
"""
import argparse
import ast
from collections import Counter
from hashlib import sha256
from pathlib import Path
import re
import subprocess
import sys
from types import SimpleNamespace

M1N1_REVISION = "cf37927d6bf47c502136e7d2c9e61f946b0b8745"
AURORA_REVISION = "fc0a069587a6588426d9d9a87b6ad45389ef629d"
M1N1_FILES = {
    "proxyclient/m1n1/fw/agx/initdata.py": "e9859a76e9397f01aedc43b8627cabd7f80a35f00e34f990673f3e21e8ea99f9",
    "proxyclient/m1n1/fw/agx/channels.py": "d1486e64d0b8e60d3272f29cce06a20c564bbf75f89d79b15fb24522132fe60e",
    "proxyclient/m1n1/agx/initdata.py": "b8e79ad00dad580f81339c0d5f13610c3ad4ee5eaaa550f843acbaf6e6ea5851",
    "rust/src/gpu/raw.rs": "71b2d4f0166f9a52f80d425b4bab5620efc41e5bedc67036e76f9cf40f994264",
    "rust/src/gpu/types.rs": "713bc4eb126cf40bc31a20a3994b92d09512d441d7f13450c90394b91a1ef590",
    "rust/src/float.rs": "dfedff9bf79540e5f9dc65eae64c280179e64d9a0f85c8d6bf6284a8397d2ccd",
    "rust/versions/src/lib.rs": "aba56a72ed8c982f7c6143b5f298105c24f5afd337e32ca7049bb7c7b45d89a4",
}
AURORA_FILES = {
    "fw-initdata.rs": "6d340afb9650e94d137c3458828712dafda16fd038ef41a505ac11db30dd0224",
    "fw-channels.rs": "8fdcc6cadd3c8cba46250545d37b899e299c2e2c4b0d5816334cbc95521e7bf6",
    "asahi-initdata.rs": "c627913da36e47574227d45bb2064ec35a94147cfbf58fe39e9ed619d7d252e5",
    "asahi-channel.rs": "10c5f1682c59ce2e0d7722ccd61dc3e72b795a3debd1612f026e5cc684849a58",
    "asahi-gpu.rs": "d1e24f165b4226fc15192d7c128b066ad93c6a7266c873b005d75be40315b08f",
    "asahi-t8112.rs": "7136e5f8a9357731299d3c097a61916e01beba0a4798b4a347e5562ab810c639",
}


def check(actual, expected, case):
    if actual != expected:
        if isinstance(actual, bytes) and isinstance(expected, bytes):
            first = next((i for i, (a, b) in enumerate(zip(actual, expected)) if a != b), min(len(actual), len(expected)))
            raise SystemExit(f"FAIL {case}: bytes differ at {first:#x}; lengths {len(actual):#x}/{len(expected):#x}")
        raise SystemExit(f"FAIL {case}: {actual!r} != {expected!r}")


def layout_item(source, name):
    """Keep the actual repr and complete struct declaration; discard derives/impls."""
    match = re.search(r"#\[repr\([^\]]+\)\]\s*pub\(crate\) struct " + name + r"\b", source)
    if match is None:
        raise SystemExit(f"Missing pinned layout {name}")
    start = source.index("{", match.start())
    depth = 1
    end = start + 1
    while depth:
        depth += (source[end] == "{") - (source[end] == "}")
        end += 1
    return source[match.start():end]


def rust_layouts(m1n1, aurora, out):
    root_target = (Path.cwd() / "target").resolve()
    if not out.resolve().is_relative_to(root_target):
        raise SystemExit("--probe-out must be under this checkout's target/")
    out.mkdir(parents=True, exist_ok=True)
    channel_source = (aurora / "fw-channels.rs").read_text()
    selected = "\n".join(layout_item(channel_source, name) for name in ["ChannelState", "FwCtlChannelState", "RawFwLogMsg", "RawFwLogPayloadMsg", "RawKTraceMsg"])
    program = r'''#![allow(dead_code)]
#[path="FLOAT"] mod float;
mod gpu {
    #[path="TYPES"] pub(crate) mod types;
    #[path="RAW"] pub(crate) mod raw;
}
mod aurora {
    use crate::gpu::types::*;
    use core::marker::PhantomData;
    use core::sync::atomic::AtomicU32;
    SELECTED
}
use core::mem::{size_of,offset_of};
use gpu::raw::*;
fn main() {
    println!("HW_CAL_A_BYTES\t{:x}",size_of::<HwDataAG14V13_5>());
    println!("HW_CAL_B_BYTES\t{:x}",size_of::<HwDataBG14V13_5>());
    println!("GLOBALS_BYTES\t{:x}",size_of::<GlobalsG14V13_5>());
    println!("GLOBALS_FAULT_CONTROL\t{:x}",offset_of!(GlobalsG14V13_5,fault_control));
    println!("GLOBALS_PENDING_STAMPS\t{:x}",offset_of!(GlobalsG14V13_5,pending_stamps));
    println!("GLOBALS_FAULT_INFO\t{:x}",offset_of!(GlobalsG14V13_5,fault_info));
    println!("HW_A_MAX_FREQUENCY_MHZ\t{:x}",offset_of!(HwDataAG14V13_5,max_freq_mhz));
    println!("HW_B_MAX_PSTATE\t{:x}",offset_of!(HwDataBG14V13_5,max_pstate));
    println!("HW_B_FREQUENCIES_MHZ\t{:x}",offset_of!(HwDataBG14V13_5,frequencies));
    println!("HW_B_UNKNOWN_PAGE\t{:x}",offset_of!(HwDataBG14V13_5,unk_30));
    println!("HW_B_TIMESTAMP_BASE\t{:x}",offset_of!(HwDataBG14V13_5,timestamp_area_base));
    println!("HW_B_IO_MAPPINGS\t{:x}",offset_of!(HwDataBG14V13_5,io_mappings));
    println!("HW_B_SRAM_POINTER\t{:x}",offset_of!(HwDataBG14V13_5,sgx_sram_ptr));
    println!("HW_B_CHIP_ID\t{:x}",offset_of!(HwDataBG14V13_5,chip_id));
    println!("HW_B_TTBAT_PHYSICAL\t{:x}",offset_of!(HwDataBG14V13_5,uat_ttb_base));
    println!("IO_MAPPING_BYTES\t{:x}",size_of::<IOMapping>());
    println!("FW_LOG_NOTIFICATION_BYTES\t{:x}",size_of::<aurora::RawFwLogMsg>());
    println!("FW_LOG_PAYLOAD_ENTRY_BYTES\t{:x}",size_of::<aurora::RawFwLogPayloadMsg>());
    println!("CHANNEL_STATE_BYTES\t{:x}",size_of::<aurora::ChannelState<'static>>());
    println!("CHANNEL_WRITE_POINTER\t{:x}",offset_of!(aurora::ChannelState<'static>,write_ptr));
    println!("FW_CONTROL_STATE_BYTES\t{:x}",size_of::<aurora::FwCtlChannelState<'static>>());
    println!("FW_CONTROL_WRITE_POINTER\t{:x}",offset_of!(aurora::FwCtlChannelState<'static>,write_ptr));
    println!("KTRACE_ENTRY_BYTES\t{:x}",size_of::<aurora::RawKTraceMsg>());
}
'''
    for token, path in [("FLOAT", "rust/src/float.rs"), ("TYPES", "rust/src/gpu/types.rs"), ("RAW", "rust/src/gpu/raw.rs")]:
        program = program.replace(token, str((m1n1 / path).resolve()))
    program = program.replace("SELECTED", selected)
    probe_source = out / "layout-probe.rs"
    probe_source.write_text(program)
    library_name = subprocess.check_output(["rustc", "--print", "file-names", "--crate-name", "versions", "--crate-type", "proc-macro", "-"], input=b"", stderr=subprocess.PIPE).decode().strip()
    library = out / library_name
    executable = out / "layout-probe"
    commands = [
        ["rustc", "--crate-name", "versions", "--crate-type", "proc-macro", "--edition", "2021", "--extern", "proc_macro", str(m1n1 / "rust/versions/src/lib.rs"), "-o", str(library)],
        ["rustc", "--edition", "2021", "--extern", f"versions={library}", str(probe_source), "-o", str(executable)],
    ]
    for command in commands:
        subprocess.run(command, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    output = subprocess.check_output([str(executable)], text=True)
    print("Compiled primary-source layouts:")
    print(output, end="")
    return {name: int(value, 16) for name, value in (line.split("\t") for line in output.splitlines())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--m1n1", required=True, type=Path)
    parser.add_argument("--aurora-reference", required=True, type=Path)
    parser.add_argument("--probe-out", required=True, type=Path)
    parser.add_argument("--vectors", required=True, type=Path)
    args = parser.parse_args()
    for root, paths in [(args.m1n1, M1N1_FILES), (args.aurora_reference, AURORA_FILES)]:
        for path, digest in paths.items():
            check(sha256((root / path).read_bytes()).hexdigest(), digest, path)
    probe = rust_layouts(args.m1n1, args.aurora_reference, args.probe_out)
    sys.dont_write_bytecode = True
    sys.path.insert(0, str((args.m1n1 / "proxyclient").resolve()))
    from m1n1.constructutils import Ver
    Ver.set_version_key("V", "V13_5")
    Ver.set_version_key("G", "G14")
    from m1n1.fw.agx import channels as c, initdata as d
    from m1n1.hw.uat import MemoryAttr
    check("m1n1.setup" in sys.modules, False, "no setup import")
    for rust_name, python_type in [("HW_CAL_A_BYTES", d.AGXHWDataA), ("HW_CAL_B_BYTES", d.AGXHWDataB), ("GLOBALS_BYTES", d.InitData_RegionC)]:
        check(probe[rust_name], python_type.sizeof(), rust_name)
    d.AGXHWDataB._reloadcls()
    for rust_name, python_type, field in [
        ("GLOBALS_FAULT_CONTROL", d.InitData_RegionC, "fault_control"),
        ("HW_A_MAX_FREQUENCY_MHZ", d.AGXHWDataA, "max_freq_mhz"),
        ("HW_B_MAX_PSTATE", d.AGXHWDataB, "max_pstate"),
        ("HW_B_FREQUENCIES_MHZ", d.AGXHWDataB, "frequencies"),
    ]:
        python_type._reloadcls()
        check(probe[rust_name], python_type._off[field][0], rust_name)
        source = Path(__file__).resolve().parents[1] / "src" / ("bootstrap.rs" if rust_name == "GLOBALS_FAULT_CONTROL" else "params.rs")
        match = re.search(r"pub const " + rust_name + r": usize = (0x[0-9a-f]+);", source.read_text())
        check(probe[rust_name], int(match[1], 16), "native " + rust_name)
    for rust_name, field in [("HW_B_UNKNOWN_PAGE", "unk_30"), ("HW_B_TIMESTAMP_BASE", "timestamp_region_base"), ("HW_B_IO_MAPPINGS", "io_mappings"), ("HW_B_SRAM_POINTER", "sgx_sram_ptr"), ("HW_B_CHIP_ID", "chip_id"), ("HW_B_TTBAT_PHYSICAL", "gpu_region_base")]:
        check(probe[rust_name], d.AGXHWDataB._off[field][0], rust_name)
    check(probe["IO_MAPPING_BYTES"], d.IOMapping.sizeof(), "IO mapping size")
    check(probe["FW_LOG_PAYLOAD_ENTRY_BYTES"], c.FWLogMsg.sizeof(), "FWLog payload size")

    primary_builder = ast.parse((args.m1n1 / "proxyclient/m1n1/agx/initdata.py").read_text())
    io_function = next(item for item in primary_builder.body if isinstance(item, ast.FunctionDef) and item.name == "build_iomappings")
    io_namespace = {"IOMapping": d.IOMapping, "MemoryAttr": MemoryAttr}
    exec(compile(ast.Module(body=[io_function], type_ignores=[]), "pinned-build_iomappings", "exec"), io_namespace)

    # Compare the pinned hardware table, including three write-policy differences
    # from Python. Each selected T8112 request is one range on one die.
    hardware_text = (args.aurora_reference / "asahi-t8112.rs").read_text()
    hardware_text = hardware_text.split("io_mappings: &[", 1)[1].split("],", 1)[0]
    hardware = []
    for line in hardware_text.splitlines():
        line = line.split("//", 1)[0].strip().rstrip(",")
        if not line:
            continue
        if line == "None":
            hardware.append(None)
            continue
        match = re.fullmatch(r"Some\(IOMapping::new\(([^)]+)\)\)", line)
        if match is None:
            raise SystemExit(f"Unrecognized pinned T8112 request: {line}")
        values = [part.strip() for part in match.group(1).split(",")]
        physical, per_die, count, size, stride, writable = values
        check((per_die, count, stride), ("false", "1", "0"), "single-range IO request")
        hardware.append((int(physical, 16), int(size, 16), writable == "true"))
    check(len(hardware), 20, "Aurora hardware-table slots")

    def channel(index, base):
        result = c.ChannelInfo.parse(bytes(16))
        result.state_addr = base + 0x10000 + index * 0x1000
        result.ringbuffer_addr = base + 0x400000 + index * 0x20000
        return result

    def initial_data(base):
        obj = d.InitData()
        obj.ver_info = (0x6ba0, 0x1f28, 0x601, 0xb0)
        obj.regionA_addr = base + 0x8000000
        obj.regionB_addr = base + 0x8100000
        obj.regionC_addr = base + 0x8200000
        obj.fw_status_addr = base + 0x8300000
        obj.uat_page_size, obj.uat_page_bits, obj.uat_num_levels = 0x4000, 14, 3
        obj.uat_level_info = [d.UatLevelInfo(36, 8, 0xffffffc000), d.UatLevelInfo(25, 2048, 0xffffffc000), d.UatLevelInfo(14, 2048, 0xffffffc000)]
        obj.host_mapped_fw_allocations = 1
        return obj.build()

    def runtime(base):
        obj = d.InitData_RegionB.parse(bytes(d.InitData_RegionB.sizeof()))
        for index, name in enumerate(c.channelNames[:17]):
            setattr(obj.channels, name, channel(index, base))
        for name, offset in [
            ("stats_ta_addr", 0x1000000), ("stats_3d_addr", 0x1100000), ("stats_cp_addr", 0x1200000),
            ("hwdata_a_addr", 0x1300000), ("fault_info_addr", 0x1400000), ("unkptr_198", 0x1500000),
            ("hwdata_b_addr", 0x1600000), ("hwdata_b_addr2", 0x1600000), ("fwlog_ring2", 0x1700000),
            ("unkptr_1b8", 0x1800000), ("unkptr_1c0", 0x1900000), ("unkptr_1c8", 0x1a00000),
            ("buffer_mgr_ctl_addr", 0x1b00000),
        ]:
            setattr(obj, name, base + offset)
        obj.buffer_mgr_ctl_gpu_addr = 0x420000000
        obj.unk_6b38 = 0xff
        return obj.build()

    def patched_b(base):
        expected = bytearray((index * 37 + 19) & 255 for index in range(d.AGXHWDataB.sizeof()))
        expected[probe["HW_B_CHIP_ID"]:probe["HW_B_CHIP_ID"] + 4] = (0x8112).to_bytes(4, "little")
        class Allocator:
            index = 0
            def malloc(self, _size):
                address = base + 0x4000000 + self.index * 0x200000
                self.index += 1
                return address
        recorder = []
        fake = SimpleNamespace(io_allocator=Allocator(), uat=SimpleNamespace(iomap_at=lambda *a, **k: recorder.append((a, k))))
        mappings = io_namespace["build_iomappings"](fake, 0x8112)
        check((len(mappings), len(recorder)), (25, 12), "T8112 IO slots")
        differences = []
        for index, request in enumerate(hardware):
            mapping = mappings[index]
            if request is None:
                check(mapping.build(), bytes(32), f"unused IO slot {index}")
            else:
                physical, size, writable = request
                check((mapping.phys_addr, mapping.size, mapping.range_size), (physical, size, size), f"IO slot {index}")
                if mapping.readwrite != int(writable):
                    differences.append(index)
                mapping.readwrite = int(writable)
        check(differences, [16, 17, 18], "known IO write-policy differences")
        for name, value in [("HW_B_UNKNOWN_PAGE", 0x7fffff8000), ("HW_B_TIMESTAMP_BASE", base + 0x3000000), ("HW_B_SRAM_POINTER", 0), ("HW_B_TTBAT_PHYSICAL", 0x810000000)]:
            offset = probe[name]
            expected[offset:offset + 8] = value.to_bytes(8, "little")
        table = b"".join(item.build() for item in mappings)
        offset = probe["HW_B_IO_MAPPINGS"]
        expected[offset:offset + len(table)] = table
        return bytes(expected)

    counts = Counter()
    for number, line in enumerate(args.vectors.read_text().splitlines(), 1):
        kind, *row = line.split("\t")
        counts[kind] += 1
        case = f"line {number} ({kind})"
        if kind == "layout":
            index, item_bytes, entries, subchannels, state_bytes, write_pointer = [int(value, 16) for value in row]
            rings = c.channelRings[index]
            expected_item_bytes = probe["FW_LOG_NOTIFICATION_BYTES"] if index == 14 else rings[0][1]
            state = "FW_CONTROL" if index == 17 else "CHANNEL"
            check((item_bytes, entries, subchannels, state_bytes, write_pointer), (expected_item_bytes, rings[0][2], len(rings), probe[f"{state}_STATE_BYTES"], probe[f"{state}_WRITE_POINTER"]), case)
            continue
        if kind == "fwctl":
            base, slot, pages = (int(value, 16) for value in row[:3])
            packet = c.FWCtlMsg()
            packet.addr, packet.unk_8, packet.context_id = base, 0, slot
            packet.unk_10, packet.unk_12 = pages, 2
            check(bytes.fromhex(row[3]), packet.build(), case)
            continue
        base, actual = int(row[0], 16), bytes.fromhex(row[1])
        if kind == "initdata":
            expected = initial_data(base)
        elif kind == "runtime":
            expected = runtime(base)
        elif kind == "status":
            obj = d.InitData_FWStatus()
            obj.fwctl_channel = channel(17, base)
            expected = obj.build()
        elif kind == "hwdata-b":
            expected = patched_b(base)
        elif kind == "fragment-stats":
            expected = d.InitData_GPUGlobalStats3D().build()
        elif kind == "device-init":
            expected = c.DC_Init().build()
        elif kind == "device-idle-ts":
            expected = c.DC_UpdateIdleTS().build()
        else:
            raise SystemExit(f"Unknown vector type {kind}")
        check(actual, expected, case)
    check(dict(counts), {"layout": 18, "initdata": 2, "runtime": 2, "status": 2, "hwdata-b": 2, "fragment-stats": 1, "device-init": 1, "device-idle-ts": 1, "fwctl": 3}, "coverage")
    check("m1n1.setup" in sys.modules, False, "no setup import")
    print(f"PASS: {sum(counts.values())} bootstrap vectors match primary layouts/encoders; G14 / V13_5")
    print(f"m1n1 {M1N1_REVISION}; Aurora {AURORA_REVISION}")
    print("FWLog notifications follow compiled Aurora layout; payloads match m1n1.")
    print("No firmware start, MMIO, or device connection.")


if __name__ == "__main__":
    main()
