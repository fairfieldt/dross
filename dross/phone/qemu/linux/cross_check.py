#!/usr/bin/env python3
"""Boots mainline Linux on sdm845-lite, as a check on the model.

Usage: cross_check.py --kernel DIR --results DIR [--limit SECONDS] [--no-trace]

DIR holds Image, ramdisk, dtb from make_dtb.py and cmd-db from gen_cmd_db.py. Results
are boot.log, console.png, stderr.txt and touched-registers.txt: each register Linux
touched, in order of first touch, with QEMU's own trace behind it.

A pass shows the model satisfies Linux's drivers. It does not show the model matches
the silicon, and the cmd-db is invented.
"""
import argparse
import collections
import gzip
import json
import pathlib
import re
import shutil
import sys
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "probes"))
from harness import Guest  # noqa: E402

CMDLINE = ("earlycon=qcom_geni,0xa84000 console=tty0 console=ttyMSM0,115200n8 clk_ignore_unused "
           "pd_ignore_unused cpuidle.off=1 rdinit=/init loglevel=7")
READY = b"SDM845-LITE-INIT: userspace reached"
TRACE_LINE = re.compile(r"memory_region_ops_(read|write) cpu (-?\d+) mr \S+ addr (0x[0-9a-f]+) "
                        r"value (0x[0-9a-f]+) size (\d+) name '([^']*)'")


def first_touches(trace, out):
    """Reduces QEMU's MMIO trace to one line per register, in order of first touch."""
    order = collections.OrderedDict()
    with open(trace, errors="replace") as lines:
        for line in lines:
            match = TRACE_LINE.search(line)
            if not match:
                continue
            kind, _, addr, value, size, name = match.groups()
            key = (kind, int(addr, 16), name)
            if key in order:
                order[key][0] += 1
            else:
                order[key] = [1, value, size]
    with open(out, "w") as file:
        file.write("# Registers Linux touched on sdm845-lite, in order of first touch.\n"
                   "# Emulator only: the values are this model's, never a phone's.\n"
                   "# order op address size first-value count region\n")
        for index, ((kind, addr, name), (count, value, size)) in enumerate(order.items()):
            file.write(f"{index:5} {kind:5} 0x{addr:010x} {size} {value:>18} {count:7} {name}\n")
    return len(order)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--kernel", type=pathlib.Path, required=True)
    parser.add_argument("--results", type=pathlib.Path, required=True)
    parser.add_argument("--limit", type=int, default=240)
    parser.add_argument("--no-trace", action="store_true")
    args = parser.parse_args()
    args.results.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        trace = pathlib.Path(tmp) / "trace.log"
        qemu_args = ["-d", "unimp,guest_errors", "-D", str(trace)]
        if not args.no_trace:
            qemu_args += ["-trace", "memory_region_ops_*"]
        guest = Guest(image=args.kernel / "Image", ramdisk=(args.kernel / "ramdisk").read_bytes(),
                      dtb=(args.kernel / "dtb").read_bytes(),
                      cmd_db=(args.kernel / "cmd-db").read_bytes(),
                      fields={"cmdline": CMDLINE}, args=qemu_args, limit=args.limit,
                      socket_console=True)
        seen = b""
        started = time.time()
        reached = False
        guest.console.settimeout(1)
        try:
            while time.time() - started < args.limit and guest.proc.poll() is None:
                try:
                    data = guest.console.recv(65536)
                except TimeoutError:
                    continue
                if not data:
                    break
                seen += data
                if READY in seen and not reached:
                    reached = True
                    # Past the consoles' flush and init's message.
                    time.sleep(1)
                    guest.qmp.cmd("screendump", filename=str(args.results / "console.png"),
                                  format="png")
                if b"reboot: Power down" in seen:
                    break
        finally:
            status = guest.proc.poll()
            (args.results / "boot.log").write_bytes(seen)
            (args.results / "stderr.txt").write_text(guest.stderr_text())
            if not reached:
                try:
                    guest.qmp.cmd("screendump", filename=str(args.results / "console.png"),
                                  format="png")
                except Exception as err:  # QEMU may be gone, and the log says why.
                    print(f"no screendump: {err}")
            guest.close()
        count = 0
        if trace.exists():
            count = first_touches(trace, args.results / "touched-registers.txt")
            with open(trace, "rb") as src, gzip.open(args.results / "trace.log.gz", "wb") as dst:
                shutil.copyfileobj(src, dst)
        summary = {"userspace_reached": reached, "seconds": round(time.time() - started, 1),
                   "registers_touched": count, "qemu_status": status,
                   "console_bytes": len(seen)}
        (args.results / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if reached else 1


if __name__ == "__main__":
    sys.exit(main())
