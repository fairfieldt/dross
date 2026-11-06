#!/usr/bin/env python3
"""Runs sdm845-lite probes under HVF, several guests at once, and checks their logs.

Usage: test.py [--runs N] [--parallel N] [--results DIR] PROBE...

A pass shows that the model agrees with this repo's reading of the hardware. It
says nothing about a real phone.
"""
import argparse
import concurrent.futures
import functools
import json
import pathlib
import random
import re
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from harness import Guest, PROBES, QEMU, TARGET, minimal_dtb  # noqa: E402


def run_probe(name, **guest_args):
    guest = Guest(name, limit=30, **guest_args)
    try:
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        serial = guest.serial_text()
        ok = end == "off" and f"PROBE PASS {name}" in log and "FAIL" not in log
        # The RAM log restarts on a reset. The console keeps every boot.
        if not serial.endswith(log):
            return False, f"console and RAM log differ.\nconsole:\n{serial}\nlog:\n{log}"
        return ok, f"end: {end}\n{log}\nstderr: {guest.stderr_text()}"
    finally:
        guest.close()


def run_smp(_index):
    return run_probe("smp")


def refused(args, load):
    """Returns QEMU's stderr if it refuses to start, or None if it starts."""
    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        path = pathlib.Path(tmp) / "load.json"
        path.write_text(load)
        run = subprocess.run(["timeout", "5", str(QEMU), "-accel", "hvf", "-nodefaults",
                              "-display", "none", "-M", f"sdm845-lite,load={path}"] + args,
                             capture_output=True, text=True, stdin=subprocess.DEVNULL)
        return run.stderr.strip() if run.returncode not in (0, 124) else None


def run_abl(index):
    if index == 0:
        probe = f"{PROBES}/abl.bin"
        good = json.dumps({"kernel": probe, "kernel_entry": 0x80080000,
                           "dtb": probe, "dtb_addr": 0x83200000})
        for what, args, load in [
            ("-kernel", ["-kernel", probe], good),
            ("no JSON", [], "not json"),
            ("no entry", [], json.dumps({"kernel": probe, "dtb": probe, "dtb_addr": 1})),
            ("missing image", [], good.replace(probe, "/nonexistent")),
            ("entry below RAM", [], good.replace(str(0x80080000), "4096")),
        ]:
            error = refused(args, load)
            if not error:
                return False, f"QEMU accepted a bad boot: {what}"
    return run_probe("abl", initrd=b"INITRD-MAGIC-OK!" + bytes(4096))


def run_geni(index):
    """Plays the far end of the UART: the probe says READY-x, this answers."""
    guest = Guest("geni", limit=30, socket_console=True)
    rng = random.Random(index)
    block = rng.randbytes(2000)
    try:
        seen = guest.expect(b"READY-HOLD\n")
        guest.console.sendall(b"held")
        seen = guest.expect(b"READY-POLL\n", seen)
        guest.console.sendall(b"abcdefghij")
        seen = guest.expect(b"READY-IRQ\n", seen)
        for start in range(0, len(block), 300):
            guest.console.sendall(block[start:start + 300])
        seen = guest.expect(b"ECHO-START\n", seen)
        while len(seen) < len(block):
            data = guest.console.recv(65536)
            if not data:
                break
            seen += data
        echo, seen = seen[:len(block)], seen[len(block):]
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        ok = (end == "off" and "PROBE PASS geni" in log and "FAIL" not in log and echo == block)
        return ok, (f"end: {end}, echo matches: {echo == block} ({len(echo)} of {len(block)})\n"
                    f"{log}\nstderr: {guest.stderr_text()}")
    except OSError as err:
        return False, f"{err}\n{guest.stderr_text()}"
    finally:
        guest.close()


OP = dict(R8=1, R16=2, R32=3, R64=4, W8=5, W16=6, W32=7, W64=8, LDP=9, STP=10, LDPQ=11,
          STPQ=12, EXEC=13, DC_CIVAC=14, RW32=15)
TRAP_EXIT = 77
FB_END = 0x9d400000 + 1080 * 2340 * 4


def nomap_tables():
    """Reads the generated regions and windows back from the QEMU tree."""
    text = (QEMU.parent.parent / "hw/arm/sdm845-lite-nomap.h.inc").read_text()
    regions, windows = text.split("sdm845_nomap_windows")
    pattern = r'\{ (0x[0-9a-f]+), (0x[0-9a-f]+), "([^"]+)" \}'
    parse = lambda part: [(int(a, 16), int(b, 16), c) for a, b, c in re.findall(pattern, part)]
    return parse(regions), parse(windows)


def trap_guest(ops, **guest_args):
    """Runs a list of accesses and returns (exit status or None, stderr, log, guest log)."""
    blob = b"".join(struct.pack("<QQ", OP[op], addr) for op, addr in ops) + bytes(16)
    guest = Guest("trap", limit=30, initrd=blob, **guest_args)
    try:
        end = guest.wait_off()
        if end == "exited":
            return guest.proc.returncode, guest.stderr_text(), guest.serial_text(), None
        if end == "timeout":
            return "timeout", guest.stderr_text(), guest.serial_text(), None
        dtb = guest.path / "loaded.dtb"
        guest.qmp.cmd("pmemsave", val=0x83200000, size=4096, filename=str(dtb))
        return None, guest.stderr_text(), guest.ram_log(), dtb.read_bytes()
    finally:
        guest.close()


def expect_trap(op, addr, name, problems):
    status, stderr, _, _ = trap_guest([(op, addr)])
    text = f"at 0x{addr:x} in {name}"
    if status != TRAP_EXIT or text not in stderr or "no-map access" not in stderr:
        problems.append(f"{op} 0x{addr:x}: status {status}, wanted {TRAP_EXIT} with {text!r}: {stderr!r}")
    return f"{op:8} 0x{addr:x}: exit {status}: {stderr.strip()}"


def run_trap(_index):
    regions, windows = nomap_tables()
    problems = []
    if len(regions) != 22 or sum(r[1] for r in regions) != 344297472:
        problems.append(f"table has {len(regions)} regions, {sum(r[1] for r in regions)} bytes")

    # Both ends of every region. The framebuffer's region traps only past the buffer.
    jobs = []
    for base, size, name in regions:
        first = (0x9dda4000 if name.startswith("splash") else base)
        jobs.append(("R8", first, name))
        jobs.append(("W8", base + size - 1, name))
    # Every kind of access. Many of these have no syndrome, which HVF can't emulate.
    hyp = regions[0]
    for op in ("R8", "R16", "R32", "R64", "W8", "W16", "W32", "W64", "LDP", "STP",
               "LDPQ", "STPQ", "EXEC", "DC_CIVAC"):
        jobs.append((op, hyp[0] + 0x1000, hyp[2]))
    # Padding: free on the phone, but HVF can't map it apart from its neighbour.
    for addr, beside in [(0x8c417000, "ipa-gsi@8c410000+gpu@8c415000"),
                         (0xf5d02000, "rmtfs-region@f5b00000"),
                         (0xf5d03ffc, "rmtfs-region@f5b00000")]:
        jobs.append(("R32", addr, f"16 KiB padding beside {beside}"))
        jobs.append(("STP", addr & ~15, f"16 KiB padding beside {beside}"))
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        reports = list(pool.map(lambda job: expect_trap(*job, problems), jobs))

    # RAM right beside every window stays RAM, and the framebuffer's region is RAM up
    # to the window.
    ops = [("RW32", 0x9d400000), ("RW32", FB_END - 4), ("RW32", 0x9dda4000 - 4)]
    starts = {w[0] for w in windows}
    ends = {w[0] + w[1] for w in windows}
    for base, size, _ in windows:
        if base not in ends:
            ops.append(("RW32", base - 4))
        if base + size not in starts:
            ops.append(("RW32", base + size))
    status, stderr, log, dtb = trap_guest(ops)
    if status is not None or "PROBE PASS trap" not in log or "FAIL" in log:
        problems.append(f"RAM beside windows: status {status}: {stderr}\n{log}")
    elif dtb:
        # The board lists the padding in the tree's reservations, and nothing else.
        offset = struct.unpack_from(">I", dtb, 16)[0]
        reserved = []
        while struct.unpack_from(">QQ", dtb, offset) != (0, 0):
            reserved.append(struct.unpack_from(">QQ", dtb, offset))
            offset += 16
        if reserved != [(0x8c417000, 0x1000), (0xf5d02000, 0x2000)]:
            problems.append(f"/memreserve/ is {reserved}")

    # An image can't be placed in no-map memory. 35 MiB is ABL's limit, and ends there.
    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        path = pathlib.Path(tmp)
        dtb_file = path / "dtb"
        dtb_file.write_bytes(minimal_dtb())
        for mib, want_refused in [(35, False), (35 + 1, True)]:
            initrd = path / f"initrd{mib}"
            with open(initrd, "wb") as f:
                f.truncate(mib << 20)
            load = {"kernel": f"{PROBES}/trap.bin", "kernel_entry": "0x80080000", "dtb": str(dtb_file),
                    "dtb_addr": "0x83200000", "initrd": str(initrd), "initrd_addr": "0x83400000"}
            error = refused([], json.dumps(load))
            if bool(error) != want_refused or (error and "overlaps no-map hyp-mem" not in error):
                problems.append(f"{mib} MiB initrd: refused={error!r}, wanted {want_refused}")

    # A pair to ordinary MMIO can't be emulated. It gets a name, not an assert.
    status, stderr, _, _ = trap_guest([("LDP", 0xa84000)])
    if status != 1 or "access with no syndrome at IPA 0xa84000 in qcom-geni-uart" not in stderr:
        problems.append(f"LDP to GENI: status {status}: {stderr!r}")

    # The monitor can look without tripping it.
    guest = Guest("trap", limit=30, initrd=struct.pack("<QQ", OP["R8"], 0x80080000) + bytes(16))
    try:
        guest.wait_off()
        text = guest.qmp.cmd("human-monitor-command", **{"command-line": "xp /x 0x85700000"})
        if "85700000" not in text or guest.proc.poll() is not None:
            problems.append(f"monitor read of a window: {text!r}")
    finally:
        guest.close()

    return not problems, (f"{len(jobs)} accesses each stopped QEMU with exit {TRAP_EXIT} and the right "
                          f"report, {len(ops)} beside windows worked\n" + "\n".join(problems + reports))


def check_frame(path, seed):
    """Compares every pixel of a PPM screendump. Returns a problem or None."""
    data = pathlib.Path(path).read_bytes()
    width, height = 1080, 2340
    header = f"P6\n{width} {height}\n255\n".encode()
    if not data.startswith(header):
        return f"bad header {data[:20]!r}"
    pixels = data[len(header):]
    if len(pixels) != width * height * 3:
        return f"{len(pixels)} bytes of pixels"
    reds = bytes(((x >> 2) + seed) & 0xff for x in range(width))
    for y in range(height):
        row = pixels[y * width * 3:(y + 1) * width * 3]
        green = (y >> 2) & 0xff
        if row[0::3] != reds or row[1::3] != bytes([green]) * width:
            return f"row {y} differs"
        if row[2::3] != bytes(((x ^ y) + seed) & 0xff for x in range(width)):
            return f"row {y} blue differs"
    return None


def run_scanout(index, results=None):
    guest = Guest("scanout", limit=60, socket_console=True)
    try:
        seen = guest.expect(b"PAINTED-1\n")
        shot = guest.path / "1.ppm"
        guest.qmp.cmd("screendump", filename=str(shot))
        problem = check_frame(shot, 0)
        if results is not None and index == 0:
            guest.qmp.cmd("screendump", filename=str(results / "scanout.png"), format="png")
        guest.console.sendall(b"g")
        seen = guest.expect(b"PAINTED-2\n", seen)
        shot = guest.path / "2.ppm"
        guest.qmp.cmd("screendump", filename=str(shot))
        problem = problem or check_frame(shot, 0x40)
        guest.console.sendall(b"g")
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        ok = end == "off" and "PROBE PASS scanout" in log and "FAIL" not in log and not problem
        return ok, f"end: {end}, frames: {problem or 'all pixels match'}\n{log}\nstderr: {guest.stderr_text()}"
    except (OSError, RuntimeError) as err:
        return False, f"{err}\n{guest.stderr_text()}"
    finally:
        guest.close()


PROBE_RUNNERS = {"smp": run_smp, "abl": run_abl, "geni": run_geni, "scanout": run_scanout,
                 "trap": run_trap}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("probes", nargs="+", choices=sorted(PROBE_RUNNERS))
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--parallel", type=int, default=1)
    parser.add_argument("--results", type=pathlib.Path, default=TARGET / "qemu-probes" / "results")
    parser.add_argument("--dtb", type=pathlib.Path, help="check the no-map table against this tree")
    args = parser.parse_args()
    args.results.mkdir(parents=True, exist_ok=True)

    if args.dtb:
        generator = pathlib.Path(__file__).resolve().parent.parent / "gen-nomap.py"
        fresh = subprocess.run([sys.executable, "-I", str(generator), str(args.dtb)],
                               capture_output=True, text=True, check=True).stdout
        if fresh != (QEMU.parent.parent / "hw/arm/sdm845-lite-nomap.h.inc").read_text():
            print("the no-map table in the QEMU tree differs from gen-nomap.py's output")
            return 1
        print("no-map table matches", args.dtb.name)

    failed = 0
    for name in args.probes:
        with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool:
            runner = PROBE_RUNNERS[name]
            if name == "scanout":
                runner = functools.partial(run_scanout, results=args.results)
            results = list(pool.map(runner, range(args.runs)))
        passes = sum(ok for ok, _ in results)
        bad = next((text for ok, text in results if not ok), None)
        print(f"{name}: {passes}/{args.runs} passed, {args.parallel} at once")
        (args.results / f"probe-{name}.log").write_text(
            "sdm845-lite under HVF: emulator evidence only, never run on a phone.\n"
            f"{passes}/{args.runs} runs passed, {args.parallel} at once. "
            f"{'First failure' if bad else 'Last run'}:\n{bad or results[-1][1]}")
        if bad:
            failed += 1
            print(bad)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
