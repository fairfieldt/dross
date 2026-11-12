#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""CPU only. Exact Linux function projection + finite-period/fault fixtures."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

LINUX_SHA = "5f4832f7da99e27cd4a70f104b192547ffe39123fadedc1c078e17bfdb980dee"
FUNCTIONS = ("admac_cyclic_write_one_desc", "admac_ring_noccupied_slots", "admac_drain_reports")
MACROS = ("RING_WRITE_SLOT", "RING_READ_SLOT", "RING_FULL", "RING_EMPTY", "FLAG_DESC_NOTIFY", "REG_DESC_WRITE(ch)", "REG_REPORT_READ(ch)", "REG_REPORT_RING(ch)")

def sha(data):
    return hashlib.sha256(data).hexdigest()

def function(source, name):
    found = re.search(r"^static [^\n]+\b" + name + r"\(", source, re.M)
    if not found:
        raise ValueError("missing pinned function " + name)
    start = found.start()
    brace = source.index("{", found.end())
    depth = 1
    end = brace + 1
    while depth:
        depth += (source[end] == "{") - (source[end] == "}")
        end += 1
    return source[start:end]

def projection(source):
    bodies = {name: function(source, name) for name in FUNCTIONS}
    macros = {}
    for name in MACROS:
        match = re.search(r"^#define " + re.escape(name) + r"\s+[^\n]+", source, re.M)
        if not match:
            raise ValueError("missing pinned macro " + name)
        macros[name] = match.group()
    prelude = r'''
#include <stdint.h>
#include <stddef.h>
#include <string.h>
typedef uint32_t u32;
typedef uint64_t u64;
typedef uint64_t dma_addr_t;
_Static_assert(sizeof(size_t) == 8, "qualifier requires a 64-bit host ABI");
#define GENMASK(h,l) ((UINT32_MAX >> (31-(h))) & (UINT32_MAX << (l)))
#define BIT(n) (1ul << (n))
#define FIELD_GET(mask,val) (((val) & (mask)) >> __builtin_ctz(mask))
#define lower_32_bits(val) ((u32)(val))
#define upper_32_bits(val) ((u32)((u64)(val) >> 32))
#define dev_dbg(...) ((void)0)
static int warnings;
#define WARN_ON(expr) ((expr) ? (warnings++, 1) : 0)
#define WARN_ON_ONCE(expr) WARN_ON(expr)
static u32 written[4], nwrite, nread, expected_channel;
static u32 report_input[4];
static u64 report_counter;
static u32 report_unknown, report_flags;
struct admac_data { unsigned char *base; void *dev; };
struct admac_tx { dma_addr_t buf_addr, buf_end; size_t buf_len, period_len, submitted_pos; };
static unsigned char fake_registers[0x15000];
static void writel_relaxed(u32 value, void *address) {
    if ((unsigned char *)address != fake_registers + (0x10000 + expected_channel / 2 * 4 + (expected_channel & 1) * 0x4000) || nwrite >= 4) { warnings++; return; }
    written[nwrite++] = value;
}
static u32 readl_relaxed(void *address) {
    unsigned char *ptr = address;
    if (ptr == fake_registers + 0x8074 + expected_channel * 0x200) return nread == 4 ? (1 << 8) : 1;
    if (ptr == fake_registers + 0x10100 + expected_channel / 2 * 4 + (expected_channel & 1) * 0x4000 && nread < 4) return report_input[nread++];
    warnings++; return 1 << 8;
}
'''
    wrappers = r'''
int linux_descriptor(u64 base, u64 length, u64 period, u64 submitted, u32 out[4]) {
    struct admac_data ad = { fake_registers, 0 };
    struct admac_tx tx = { base, base + length, length, period, submitted };
    expected_channel = 11; nwrite = 0; warnings = 0;
    admac_cyclic_write_one_desc(&ad, 11, &tx);
    memcpy(out, written, sizeof(written));
    return warnings || nwrite != 4;
}
int linux_occupied(u32 ring) { warnings = 0; return admac_ring_noccupied_slots(ring); }
int linux_report(const u32 input[4], u64 *counter, u32 *unknown, u32 *flags) {
    struct admac_data ad = { fake_registers, 0 };
    expected_channel = 11; nread = 0; warnings = 0;
    memcpy(report_input, input, sizeof(report_input));
    int result = admac_drain_reports(&ad, 11);
    *counter = report_counter; *unknown = report_unknown; *flags = report_flags;
    return warnings ? -1 : result;
}
'''
    # dev_dbg's actual report arguments expose the unmodified driver's u64 join.
    logger = "\n#undef dev_dbg\n#define dev_dbg(dev,format,ch,count,unk,flags) do { report_counter = (count); report_unknown = (unk); report_flags = (flags); } while (0)\n"
    text = prelude + "\n" + "\n".join(macros.values()) + "\n" + bodies[FUNCTIONS[0]] + "\n" + bodies[FUNCTIONS[1]] + logger + bodies[FUNCTIONS[2]] + wrappers
    return text.encode(), {"functions": {k: sha(v.encode()) for k, v in bodies.items()}, "macros": macros}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--linux-admac", type=Path, required=True)
    args = parser.parse_args()
    work = args.work.resolve(); evidence = args.evidence.resolve()
    work.mkdir(parents=True, exist_ok=True); evidence.mkdir(parents=True, exist_ok=True)
    if any(work.iterdir()):
        raise ValueError("--work must be an empty task-owned directory")
    here = Path(__file__).resolve().parent
    sources = [here / "check-periods.py", here / "periods-projection.rs", here.parent / "src/periods.rs", here.parent / "src/periods_tests.rs", args.linux_admac.resolve()]
    before = {str(p): sha(p.read_bytes()) for p in sources}
    data = args.linux_admac.read_bytes()
    if sha(data) != LINUX_SHA:
        raise ValueError("Linux input does not match the pinned primary source")
    (evidence / "qualified-before.json").write_text(json.dumps(before, indent=2) + "\n")
    projected, identity = projection(data.decode())
    (work / "linux-admac-projection.c").write_bytes(projected)
    commands = []
    def run(name, cmd, expect=0):
        commands.append({"name": name, "argv": list(map(str, cmd))})
        (evidence / "commands.json").write_text(json.dumps(commands, indent=2) + "\n")
        result = subprocess.run(list(map(str, cmd)), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        (evidence / (name + ".log")).write_bytes(result.stdout)
        if result.returncode != expect:
            (evidence / "failed.json").write_text(json.dumps({"passed": False, "stage": name, "actual_exit": result.returncode, "expected_exit": expect, "sources": before}, indent=2) + "\n")
            raise RuntimeError(f"{name} exit {result.returncode}; see primary log")
    run("cc", ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-Wno-unused-parameter", "-c", work / "linux-admac-projection.c", "-o", work / "projection.o"])
    run("rustc-host", ["rustc", "--edition=2024", "--test", here / "periods-projection.rs", "-C", "link-arg=" + str(work / "projection.o"), "-o", work / "periods-tests"])
    run("tests", [work / "periods-tests", "--test-threads=1", "--nocapture"])
    (work / "a64.rs").write_text("#![no_std]\n#[path = " + json.dumps(str(here.parent / "src/periods.rs")) + "] pub mod periods;\n")
    run("a64", ["rustc", "--edition=2024", "--crate-type=lib", "--target=aarch64-unknown-none", "-C", "panic=abort", work / "a64.rs", "-o", work / "periods.rlib"])
    # A NOTIFY->REPEAT corruption must be detected by the exact Linux control.
    mutated = (here.parent / "src/periods.rs").read_text().replace("pub const NOTIFY: u32 = 1 << 16;", "pub const NOTIFY: u32 = 1 << 17;")
    if mutated == (here.parent / "src/periods.rs").read_text():
        raise ValueError("negative control substitution did not match")
    (work / "periods.rs").write_text(mutated)
    (work / "periods_tests.rs").write_bytes((here.parent / "src/periods_tests.rs").read_bytes())
    harness = (here / "periods-projection.rs").read_text().replace('#[path = "../src/periods.rs"]', '#[path = "periods.rs"]')
    (work / "negative-control.rs").write_text(harness)
    run("negative-compile", ["rustc", "--edition=2024", "--test", work / "negative-control.rs", "-C", "link-arg=" + str(work / "projection.o"), "-o", work / "negative-tests"])
    run("negative-control", [work / "negative-tests", "exact_linux_descriptor_function_matches_every_fixed_span", "--exact", "--nocapture"], expect=101)
    after = {str(p): sha(p.read_bytes()) for p in sources}
    if before != after:
        raise ValueError("source changed during qualification")
    result = {"passed": True, "scope": "CPU only; finite raw-period receipts, no hardware adapter or feedback/output authority", "commands": commands, "sources": before, "source_changes": [], "projection_sha256": sha(projected), "extracted": identity, "negative_control": "NOTIFY->REPEAT is rejected by exact pinned Linux descriptor body", "generated_work": str(work), "cleanup_owner": "audio_protection_review; remove after root review"}
    (evidence / "acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({"passed": True, "acceptance": str(evidence / "acceptance.json")}))

if __name__ == "__main__":
    main()
