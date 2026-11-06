#!/usr/bin/env python3
"""Runs sdm845-lite probes under HVF, several guests at once, and checks their logs.

Usage: test.py [--runs N] [--parallel N] [--results DIR] PROBE...

A pass shows that the model agrees with this repo's reading of the hardware. It
says nothing about a real phone.
"""
import argparse
import concurrent.futures
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from harness import Guest, PROBES, TARGET  # noqa: E402


def run_smp(_index):
    guest = Guest(["-device", f"loader,file={PROBES}/smp.bin,addr=0x80080000,cpu-num=0"], limit=30)
    try:
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        ok = end == "off" and "PROBE PASS smp" in log and "FAIL" not in log
        return ok, f"end: {end}\n{log}\nstderr: {guest.stderr_text()}"
    finally:
        guest.close()


PROBE_RUNNERS = {"smp": run_smp}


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
            results = list(pool.map(PROBE_RUNNERS[name], range(args.runs)))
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
