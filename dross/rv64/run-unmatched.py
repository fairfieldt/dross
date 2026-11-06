#!/usr/bin/env python3
"""Reset a powered Unmatched through JTAG, load a RAM image, verify and boot.

The original microSD firmware/DTB and exclusive access to both FTDI channels
are required. No disk, flash, persistent U-Boot environment, or GPIO is written.
"""
import argparse
import binascii
import fcntl
import hashlib
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import termios
import time

from private_dtb import install_private_seed


def tcl_path(path):
    value = str(path.resolve())
    if any(c in value for c in "{}\\\r\n"):
        raise ValueError("image path contains unsupported Tcl characters")
    return "{" + value + "}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--port", required=True, help="UART channel B, e.g. /dev/cu.usbserial-201201")
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--live", action="store_true", help="stop capture at the required marker and leave the native system running")
    args = parser.parse_args()
    payload = args.image.read_bytes()
    if not 64 <= len(payload) <= 32 * 1024 * 1024 or payload[48:56] != b"RISCV\0\0\0":
        raise ValueError("expected a flat RISC-V boot Image, at most 32 MiB")
    config = Path(__file__).with_name("unmatched.cfg")
    args.log.parent.mkdir(parents=True, exist_ok=True)
    # Snapshot the exact payload before touching hardware; keep all evidence.
    snapshot = args.log.with_suffix(".Image")
    jtag_log = args.log.with_suffix(".openocd.log")
    for path in (args.log, snapshot, jtag_log):
        if path.exists(): raise FileExistsError(path)
    with snapshot.open("xb") as out: out.write(payload)
    with args.log.open("xb") as log, jtag_log.open("xb") as debug:
        fd = os.open(args.port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            fcntl.ioctl(fd, termios.TIOCEXCL)
            attrs = termios.tcgetattr(fd)
            attrs[0] = attrs[1] = attrs[3] = 0
            attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            attrs[4] = attrs[5] = termios.B115200
            attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
            termios.tcsetattr(fd, termios.TCSANOW, attrs)
            pending = b""
            sent = 0

            def write(data):
                while data:
                    if not select.select([], [fd], [], 5)[1]: raise TimeoutError("UART write")
                    try: data = data[os.write(fd, data):]
                    except BlockingIOError: pass

            def until(marker, timeout):
                nonlocal pending, sent
                end = time.monotonic() + timeout
                output = b""
                while time.monotonic() < end:
                    if not select.select([fd], [], [], .1)[0]: continue
                    data = os.read(fd, 65536)
                    if not data: continue
                    log.write(data); log.flush(); output += data; pending += data
                    while b"\n" in pending:
                        line, _, pending = pending.partition(b"\n")
                        # ROM bytes stay in the transcript; keep the terminal readable.
                        if not re.search(rb"rv-gpu: ROM [0-9a-f]{6} ", line):
                            print(line.decode(errors="replace").rstrip("\r"), flush=True)
                        if sent == 0 and b"rv-smoke: UART RX ready" in line:
                            write(b"Z"); sent = 1
                        elif sent == 1 and b"rv-smoke: UART RX received" in line:
                            write(b"Z"); sent = 2
                    if any(f in output for f in (b"panic:", b"panic on cpu", b"halted (failure)")):
                        raise RuntimeError("native failure; partial UART transcript retained")
                    if marker in output: return output
                raise TimeoutError(f"waiting for {marker!r}; transcript retained")

            def command(text):
                write(text.encode("ascii") + b"\r")
                return until(b"=> ", 30)

            def jtag(script, timeout=120):
                debug.write(("\nCOMMAND: " + script + "\n").encode()); debug.flush()
                subprocess.run(["openocd", "-f", str(config), "-c", script],
                               stdout=debug, stderr=subprocess.STDOUT, check=True, timeout=timeout)
                debug.flush()

            print("Resetting through JTAG; waiting for U-Boot.", flush=True)
            jtag("init; reset run; shutdown")
            until(b"Hit any key to stop autoboot", 30)
            write(b"\r"); until(b"=> ", 5)
            print("Loading the RAM image through the monitor hart.", flush=True)
            # Core 0 is the excluded S7 monitor, parked by firmware. Program-
            # buffer access works; this chip has no usable debug system-bus
            # access. Resume it on normal and handled load-error paths.
            script = ("init; targets riscv.cpu0; halt; "
                      "set failed [catch {load_image " + tcl_path(snapshot) +
                      " 0x84000000 bin} message]; resume; "
                      "if {$failed} {error $message}; shutdown")
            # Upload evidence: results/rv64/cedar-20261105/native-usb-hid-1.openocd.log.
            # Budget conservatively for larger embedded native modules.
            jtag(script, 30 + len(payload) / 16384)
            write(b"\r"); until(b"=> ", 5)
            command("pci enum")
            loaded = command("fatload mmc 0:3 0x88000000 /hifive-unmatched-a00.dtb")
            count = re.search(rb"([0-9]+) bytes read", loaded)
            if count is None: raise RuntimeError("stock DTB not loaded")
            install_private_seed(config, int(count[1]), debug)
            print("Fresh per-boot entropy installed in RAM DTB.", flush=True)
            result = command(f"crc32 0x84000000 {len(payload):x}")
            crc = re.search(rb"==>\s*([0-9a-fA-F]{8})", result)
            if not crc or int(crc[1], 16) != binascii.crc32(payload) & 0xffffffff:
                raise RuntimeError("RAM payload CRC32 mismatch; not booting")
            print(f"RAM image verified; SHA256 {hashlib.sha256(payload).hexdigest()}", flush=True)
            write(b"booti 0x84000000 - 0x88000000\r")
            marker = args.expect.encode() if args.live else b"rv64: shutdown unavailable; halted (success)"
            output = until(marker, 120)
            if args.expect.encode() not in output: raise RuntimeError("required native success marker missing")
            print("PASS: required native marker; system left running." if args.live else
                  "PASS: required native marker and successful halt.", flush=True)
        finally:
            os.close(fd)


if __name__ == "__main__":
    main()
