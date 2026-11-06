#!/usr/bin/env python3
"""Boots real dross on sdm845-lite through the real tools, as Phase 1's end-to-end test.

Usage: dross_boot.py [--results DIR] [--limit SECONDS] [--ramdisk] [--runs N] [--parallel N]
                     [--framebuffer-reg] [--console] [--trace]

Needs aarch64/build.sh virtio. Then: phone/mkboot.py with the dross tree, phone/abl_sim.py
for load.json, and the board's ABL mode. There's no console= in bootargs, so the kernel leaves
the UART alone and the framebuffer is its only output. This reads the frame back, decodes each
cell against the kernel's own font, and requires the no-map audit's line there. It also looks
for the kernel's log in guest RAM, which needs no output device, to say what ran.

Two switches change the tree, to see past a failure. Neither is the required test:
--framebuffer-reg adds a reg to the framebuffer node, which fajita's tree lacks, and --console
adds console=ttyMSM0 to bootargs, and answers the acceptance program over the UART.

--trace writes touched-registers.txt, each register dross touched in order of first touch, with
the virtual timer's enable on every redistributor checked.

Emulator only, never run on a phone. A pass shows dross agrees with this model's reading of the
hardware, and the model's ABL mode, autorefresh and handoff are assumptions from offline reading.
"""
import argparse
import concurrent.futures
import glob
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "linux"))
from cross_check import first_touches  # noqa: E402
from harness import Guest  # noqa: E402

DROSS = pathlib.Path(__file__).resolve().parents[3]
PHONE = DROSS / "phone"
IMAGE = DROSS / "target/dross-aarch64.Image"
INIT = DROSS / "target/aarch64-unknown-none/release/init"
TREE = PHONE / "fixtures/sdm845-oneplus-fajita-dross.dtb"
FB_BASE, WIDTH, HEIGHT, STRIDE = 0x9d400000, 1080, 2340, 4320
RAM_BASE, LOW_RAM = 0x80000000, 0x5700000
GICR_BASE = 0x17a60000
# fbcon.rs takes Size32 at this height. Noto Sans Mono, regular, 14 by 32, from ' ' to '~'.
CELL_W, CELL_H = 14, 32
FONT = "~/.cargo/registry/src/*/noto-sans-mono-bitmap-*/src/res_rasterized_characters/" \
       "regular_size_32_unicode-basic-latin.bin"
AUDIT = "direct map audit passed: 23 no-map regions"


def glyphs():
    """Every cell the kernel can draw, as fbcon.rs colours it, to its character."""
    font = pathlib.Path(glob.glob(os.path.expanduser(FONT))[0]).read_bytes()
    size = CELL_W * CELL_H
    table = {}
    for index in range(len(font) // size):
        cell = bytes(level * 0xd0 // 255 for level in font[index * size:(index + 1) * size])
        table.setdefault(cell, chr(0x20 + index))
    return table


def decode(pixels, table):
    """The screen as text. Returns its lines, and how many cells matched no glyph."""
    lines, unknown = [], 0
    for row in range(HEIGHT // CELL_H):
        line = []
        for col in range(WIDTH // CELL_W):
            cell = bytearray()
            for y in range(CELL_H):
                at = (row * CELL_H + y) * STRIDE + col * CELL_W * 4
                # Blue, in a8r8g8b8. fbcon.rs draws grey, so one channel carries the level.
                cell += pixels[at:at + CELL_W * 4:4]
            char = table.get(bytes(cell))
            if char is None:
                unknown += 1
                char = "�"
            line.append(char)
        lines.append("".join(line).rstrip())
    while lines and not lines[-1]:
        lines.pop()
    return lines, unknown


def run_tree_edit(*command):
    subprocess.run(["fdtput", *map(str, command)], check=True, capture_output=True)


def make_loaded(work, args):
    """The real tools, in the order a phone boot uses them."""
    image = work / "boot.img"
    tree = work / "tree.dtb"
    shutil.copyfile(TREE, tree)
    if args.framebuffer_reg:
        run_tree_edit("-t", "x", tree, "/chosen/framebuffer@9d400000", "reg", 0, hex(FB_BASE), 0, 0x2400000)
    command = [sys.executable, str(PHONE / "mkboot.py"), str(image), "--kernel", str(IMAGE), "--dtb", str(tree)]
    if args.ramdisk:
        # As aarch64/test-layouts.py does: the native init, told to reset when its checks pass.
        (work / "init.conf").write_text("reboot\n")
        subprocess.run([sys.executable, str(DROSS / "rv64/pack.py"), "--external-entropy", str(work / "bundle"),
                        f"init={INIT}", f"init.conf={work / 'init.conf'}"],
                       check=True, capture_output=True, cwd=DROSS)
        command += ["--ramdisk", str(work / "bundle")]
    subprocess.run(command, check=True, capture_output=True, cwd=DROSS)
    subprocess.run([sys.executable, str(PHONE / "abl_sim.py"), str(image), str(work / "loaded"), "--ram-gib", "8"],
                   check=True, capture_output=True, cwd=DROSS)
    if args.console:
        run_tree_edit("-t", "s", work / "loaded" / "dtb", "/chosen", "bootargs", "console=ttyMSM0,115200n8")
    return work / "loaded" / "load.json"


def log_in_ram(guest, work):
    """The kernel's log, read back from guest RAM below the first no-map region."""
    dump = work / "low-ram.bin"
    guest.qmp.cmd("pmemsave", val=RAM_BASE, size=LOW_RAM, filename=str(dump))
    records = {}
    # log_ring.rs writes "level,sequence,microseconds,-;text". Format strings in the image don't match.
    for match in re.finditer(rb"[0-7],(\d+),(\d+),-;([ -~]*)", dump.read_bytes()):
        records[int(match[1])] = match[3].decode()
    return [records[sequence] for sequence in sorted(records)]


def check_trace(trace, results):
    """What dross touched, and whether each CPU turned on the phone's virtual timer interrupt."""
    results.mkdir(parents=True, exist_ok=True)
    regions = first_touches(trace, results / "touched-registers.txt")
    text = trace.read_text(errors="replace")
    # GICR_ISENABLER0 is 0x10100 into each redistributor's 128 KiB pair of frames.
    enabled = {}
    for match in re.finditer(r"memory_region_ops_write cpu \S+ mr \S+ addr (0x[0-9a-f]+) value (0x[0-9a-f]+)", text):
        addr, value = int(match[1], 16), int(match[2], 16)
        if GICR_BASE <= addr < GICR_BASE + 8 * 0x20000 and (addr - GICR_BASE) % 0x20000 == 0x10100:
            enabled[(addr - GICR_BASE) // 0x20000] = enabled.get((addr - GICR_BASE) // 0x20000, 0) | value
    names = {}
    for line in (results / "touched-registers.txt").read_text().splitlines()[3:]:
        names[line.split()[-1]] = names.get(line.split()[-1], 0) + 1
    return {"registers_touched": regions, "by_block": names,
            "intid_19_enabled_on_cpus": sorted(cpu for cpu, bits in enabled.items() if bits >> 19 & 1),
            "gicd_touched_at_0x17a00000": any(0x17a00000 <= int(line.split()[2], 16) < 0x17a10000 for line in
                                              (results / "touched-registers.txt").read_text().splitlines()[3:]),
            "unimp_or_guest_errors": len(re.findall(r"^(?!.*memory_region_ops).*(unimplemented|invalid)", text, re.M))}


def answer_uart(guest, stop):
    """Plays the far end while the acceptance program waits for UART input."""
    seen, sent = b"", 0
    guest.console.settimeout(0.1)
    while not stop.is_set():
        try:
            data = guest.console.recv(65536)
        except TimeoutError:
            continue
        except OSError:
            break
        if not data:
            break
        seen += data
        asked = seen.count(b"UART RX ready") + seen.count(b"UART RX received")
        while sent < min(asked, 2):
            guest.console.sendall(b"Z")
            sent += 1
    guest.console_output = seen


def boot(index, args):
    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        work = pathlib.Path(tmp)
        load = make_loaded(work, args)
        fields = json.loads(load.read_text())
        qemu_args = ["-no-reboot"]
        trace = work / "trace.log"
        if args.trace:
            qemu_args += ["-d", "unimp,guest_errors", "-D", str(trace), "-trace", "memory_region_ops_*"]
        guest = Guest(load_file=load, args=qemu_args, limit=args.limit, socket_console=args.console)
        stop = threading.Event()
        reader = None
        if args.console:
            reader = threading.Thread(target=answer_uart, args=(guest, stop))
            reader.start()
        try:
            started = time.time()
            end = guest.wait_off()
            seconds = round(time.time() - started, 1)
            if reader:
                time.sleep(0.3)
                stop.set()
                reader.join()
            uart = getattr(guest, "console_output", b"") or guest.serial_text().encode()
            result = {"end": end, "seconds": seconds, "x0": hex(fields["dtb_addr"]),
                      "ramdisk": args.ramdisk, "framebuffer_reg": args.framebuffer_reg, "console": args.console,
                      "status": guest.proc.poll(), "stderr": guest.stderr_text().strip(),
                      "uart_bytes": len(uart)}
            lines = []
            if index == 0 and uart:
                args.results.mkdir(parents=True, exist_ok=True)
                (args.results / "uart.txt").write_bytes(uart)
            if guest.proc.poll() is None:
                result["log_in_ram"] = log_in_ram(guest, work)
            if guest.proc.poll() is None:
                raw = work / "frame.raw"
                guest.qmp.cmd("pmemsave", val=FB_BASE, size=STRIDE * HEIGHT, filename=str(raw))
                lines, unknown = decode(raw.read_bytes(), glyphs())
                result["unknown_cells"] = unknown
                if index == 0:
                    args.results.mkdir(parents=True, exist_ok=True)
                    guest.qmp.cmd("screendump", filename=str(args.results / "screen.png"), format="png")
                    (args.results / "screen.txt").write_text("\n".join(lines) + "\n")
            text = "\n".join(lines)
            ring = "\n".join(result.get("log_in_ram", []))
            for name, source in (("screen", text), ("ram", ring)):
                audit = re.search(r"direct map audit passed: (.*)", source)
                result[f"audit_on_{name}"] = audit[0] if audit else None
                result[f"cpus_on_{name}"] = (re.search(r"aarch64: (\d+) CPUs", source) or [None, None])[1]
            result["acceptance_in_ram"] = ("init: all checks passed" if args.ramdisk else "rv-smoke: PASS") in ring
            result["success_on_screen"] = "aarch64: shutdown (success)" in text
            result["lit_cells"] = sum(len(line) - line.count(" ") for line in lines)
            if args.trace and index == 0:
                result.update(check_trace(trace, args.results))
            result["pass"] = bool(AUDIT in text and (args.console or not result["uart_bytes"]) and
                                  not result.get("unknown_cells", 1))
            return result, lines
        finally:
            guest.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--results", type=pathlib.Path, default=DROSS / "target/qemu-probes/dross")
    parser.add_argument("--limit", type=int, default=60)
    parser.add_argument("--ramdisk", action="store_true")
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--parallel", type=int, default=1)
    parser.add_argument("--framebuffer-reg", action="store_true")
    parser.add_argument("--console", action="store_true")
    parser.add_argument("--trace", action="store_true")
    args = parser.parse_args()
    with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool:
        outcomes = list(pool.map(lambda index: boot(index, args), range(args.runs)))
    results = [result for result, _ in outcomes]
    args.results.mkdir(parents=True, exist_ok=True)
    (args.results / "results.json").write_text(json.dumps(results, indent=1) + "\n")
    print(json.dumps({key: value for key, value in results[0].items() if key != "log_in_ram"}, indent=1))
    (args.results / "log-in-ram.txt").write_text("\n".join(results[0].get("log_in_ram", [])) + "\n")
    print("--- screen, run 0")
    print("\n".join(outcomes[0][1]))
    passes = sum(result["pass"] for result in results)
    print(f"dross on sdm845-lite: {passes}/{len(results)} passed, {args.parallel} at once")
    return 0 if passes == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
