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

# No clk_ignore_unused or pd_ignore_unused: Linux turning clocks off tests the GCC stub.
CMDLINE = "earlycon=qcom_geni,0xa84000 console=tty0 console=ttyMSM0,115200n8 rdinit=/init loglevel=7"
READY = b"SDM845-LITE-INIT: userspace reached"
ASK = b"SDM845-LITE-INIT: send a line"
LINE = b"line-from-the-host\n"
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
        reached = asked = powered_off = False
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
                if ASK in seen and not asked:
                    asked = True
                    guest.qmp.cmd("screendump", filename=str(args.results / "console.png"),
                                  format="png")
                    guest.console.sendall(LINE)
                if b"reboot: Power down" in seen:
                    powered_off = True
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
        text = seen.decode(errors="replace")
        summary = {"userspace_reached": reached,
                   "uart_read_a_line": ("received: " + LINE.decode().strip()) in text,
                   "driver_console": "ttyMSM0 at MMIO 0xa84000" in text,
                   "simple_framebuffer": "simple-framebuffer" in text and "fb0:" in text,
                   "eight_cpus": "Brought up 1 node, 8 CPUs" in text,
                   "virtual_timer_on_19": bool(re.search(r"GICv3\s+19 Level\s+arch_timer", text)),
                   "uart_on_spi_354": bool(re.search(r"GICv3 386 Level\s+\S*a84000|GICv3 386 Level", text)),
                   "powered_off_by_psci": powered_off,
                   "clock_warnings": len(re.findall(r"status stuck at", text)),
                   "registers_touched": count, "qemu_status": status,
                   "seconds": round(time.time() - started, 1), "console_bytes": len(seen),
                   "note": "Emulator only. Shows the model satisfies Linux, not that it matches silicon."}
        (args.results / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=1))
        return 0 if (reached and summary["uart_read_a_line"] and summary["eight_cpus"]) else 1


if __name__ == "__main__":
    sys.exit(main())
