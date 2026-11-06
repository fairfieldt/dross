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
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from harness import Guest, PROBES, QEMU, TARGET  # noqa: E402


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


PROBE_RUNNERS = {"smp": run_smp, "abl": run_abl, "geni": run_geni, "scanout": run_scanout}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("probes", nargs="+", choices=sorted(PROBE_RUNNERS))
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--parallel", type=int, default=1)
    parser.add_argument("--results", type=pathlib.Path, default=TARGET / "qemu-probes" / "results")
    args = parser.parse_args()
    args.results.mkdir(parents=True, exist_ok=True)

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
