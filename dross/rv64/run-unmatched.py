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
import struct
import stat
import sys
import termios
import time

from private_dtb import install_private_seed
from fdt_entropy import MAX_DTB


def tcl_path(path):
    value = str(path.resolve())
    if any(c in value for c in "{}\\\r\n"):
        raise ValueError("image path contains unsupported Tcl characters")
    return "{" + value + "}"


IMAGE_LOAD = 0x84000000
IMAGE_RUN = 0x80200000
DTB_LOAD = 0x88000000
INITRD_LOAD = 0x90000000
MAX_INITRD = 64 * 1024 * 1024
RESUME_MONITOR = "init; targets riscv.cpu0; resume; shutdown"


def marker_received(output, marker):
    # The CRC result's "==> " contains the prompt as a substring. Wait for
    # an actual line-start prompt so a split UART read cannot truncate its CRC.
    if marker == b"=> ":
        return re.search(rb"(?:^|[\r\n])=> ", output) is not None
    return marker in output


def read_payload(path, maximum, label):
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= maximum:
        raise ValueError(f"invalid {label} file or size")
    with path.open('rb') as source:
        data = source.read(maximum + 1)
    if not 0 < len(data) <= maximum:
        raise ValueError(f"invalid {label} size")
    return data


def validate_layout(image, initrd_size=None):
    if not 64 <= len(image) <= 32 * 1024 * 1024 or image[48:56] != b"RISCV\0\0\0":
        raise ValueError("expected a flat RISC-V boot Image, at most 32 MiB")
    text_offset, memory_size = struct.unpack_from('<QQ', image, 8)
    if text_offset != 0x200000 or memory_size < len(image):
        raise ValueError("invalid fixed-address Image memory range")
    ranges = [("Image upload", IMAGE_LOAD, IMAGE_LOAD + memory_size),
              ("Image relocation", IMAGE_RUN, IMAGE_RUN + memory_size),
              ("DTB", DTB_LOAD, DTB_LOAD + MAX_DTB)]
    if initrd_size is not None:
        if not 0 < initrd_size <= MAX_INITRD:
            raise ValueError("initrd must be nonempty and at most 64 MiB")
        ranges.append(("initrd", INITRD_LOAD, INITRD_LOAD + initrd_size))
    for i, (name, start, end) in enumerate(ranges):
        for other, lo, hi in ranges[i + 1:]:
            if start < hi and lo < end:
                raise ValueError(f"overlapping RAM ranges: {name} and {other}")


def validate_bundle(bundle):
    # Native bundle ABI: kernel/platform/rv64/boot.rs and rv64/pack.py.
    if not 4096 <= len(bundle) <= MAX_INITRD or len(bundle) % 4096 or bundle[:8] != b'DROSSRV1':
        raise ValueError("expected a page-aligned native initrd module bundle, at most 64 MiB")
    count = struct.unpack_from('<Q', bundle, 8)[0]
    if not 0 < count <= 48:
        raise ValueError("invalid initrd module count")
    names, ranges = set(), []
    for index in range(count):
        at = 16 + index * 80
        field = bytes(bundle[at:at + 64])
        name, terminator, padding = field.partition(b'\0')
        if not name or not terminator or any(padding) or not all(c in b'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.-_' for c in name) or name in names:
            raise ValueError("invalid or duplicate initrd module name")
        if name == b'entropy.seed':
            raise ValueError("initrd must be seedless; fresh entropy is supplied privately through the DTB")
        offset, size = struct.unpack_from('<QQ', bundle, at + 64)
        end = offset + ((size + 4095) & ~4095)
        if offset < 4096 or offset % 4096 or not size or end > len(bundle):
            raise ValueError("invalid initrd module range")
        if any(offset < hi and lo < end for lo, hi in ranges):
            raise ValueError("overlapping initrd modules")
        names.add(name)
        ranges.append((offset, end))
    if b'init' not in names:
        raise ValueError("initrd module bundle has no init")


def evidence_paths(log, initrd=False):
    paths = [log, log.with_suffix('.Image'), log.with_suffix('.openocd.log')]
    if initrd:
        paths.append(log.with_suffix('.initrd'))
    if len({path.resolve() for path in paths}) != len(paths):
        raise ValueError("evidence paths must be distinct")
    for path in paths:
        tcl_path(path)  # Validate every monitor path before reset or evidence creation.
        if path.exists() or path.is_symlink():
            raise FileExistsError(path)
    return paths


def monitor_load_script(path, address, verify=False):
    action = f"load_image {tcl_path(path)} 0x{address:x} bin"
    if verify:
        action += f"; verify_image {tcl_path(path)} 0x{address:x} bin"
    return ("init; targets riscv.cpu0; halt; set failed [catch {" + action +
            "} message]; set resume_failed [catch {resume} resume_message]; "
            "if {$failed} {error $message}; if {$resume_failed} {error $resume_message}; shutdown")


def run_jtag(config, debug, script, timeout=120, resume_on_failure=False):
    debug.write(("\nCOMMAND: " + script + "\n").encode()); debug.flush()
    try:
        subprocess.run(["openocd", "-f", str(config), "-c", script],
                       stdout=debug, stderr=subprocess.STDOUT, check=True, timeout=timeout)
    except BaseException:
        if resume_on_failure:
            try:
                subprocess.run(["openocd", "-f", str(config), "-c", RESUME_MONITOR],
                               stdout=debug, stderr=subprocess.STDOUT, check=False, timeout=30)
            except BaseException:
                pass
        raise
    finally:
        debug.flush()


def boot_command(initrd_size=None):
    # U-Boot v2021.01 common/image.c boot_get_ramdisk parses raw size in hex;
    # boot_ramdisk_high treats initrd_high == ~0UL as an in-place reservation.
    # https://github.com/u-boot/u-boot/blob/v2021.01/common/image.c
    if initrd_size is None:
        return "booti 0x84000000 - 0x88000000"
    if not 0 < initrd_size <= MAX_INITRD:
        raise ValueError("initrd must be nonempty and at most 64 MiB")
    return f"booti 0x84000000 0x90000000:{initrd_size:x} 0x88000000"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--port", required=True, help="UART channel B, e.g. /dev/cu.usbserial-201201")
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--initrd", type=Path, help="seedless native module bundle, at most 64 MiB")
    parser.add_argument("--live", action="store_true", help="stop capture at the required marker and leave the native system running")
    parser.add_argument("--timeout", type=float, default=120, help="seconds allowed from boot to the end of the run")
    args = parser.parse_args()
    tcl_path(args.image)
    payload = read_payload(args.image, 32 * 1024 * 1024, "Image")
    bundle = None
    if args.initrd is not None:
        tcl_path(args.initrd)
        bundle = read_payload(args.initrd, MAX_INITRD, "initrd")
        validate_bundle(bundle)
    validate_layout(payload, None if bundle is None else len(bundle))
    outputs = evidence_paths(args.log, bundle is not None)
    config = Path(__file__).with_name("unmatched.cfg")
    args.log.parent.mkdir(parents=True, exist_ok=True)
    # Snapshot the exact payload before touching hardware; keep all evidence.
    _, snapshot, jtag_log = outputs[:3]
    initrd_snapshot = outputs[3] if bundle is not None else None
    with snapshot.open("xb") as out: out.write(payload)
    if initrd_snapshot is not None:
        with initrd_snapshot.open("xb") as out: out.write(bundle)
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
                        elif b"rv-rtc-set: send host time" in line:
                            # On the second, so the RTC starts as close to it as it can.
                            now = time.time()
                            time.sleep(1 - now % 1)
                            write(b"T%d\n" % (int(now) + 1))
                    if any(f in output for f in (b"panic:", b"panic on cpu", b"halted (failure)")):
                        raise RuntimeError("native failure; partial UART transcript retained")
                    if marker_received(output, marker): return output
                raise TimeoutError(f"waiting for {marker!r}; transcript retained")

            def command(text):
                write(text.encode("ascii") + b"\r")
                return until(b"=> ", 30)

            def jtag(script, timeout=120, resume_on_failure=False):
                run_jtag(config, debug, script, timeout, resume_on_failure)

            print("Resetting through JTAG; waiting for U-Boot.", flush=True)
            jtag("init; reset run; shutdown")
            until(b"Hit any key to stop autoboot", 30)
            write(b"\r"); until(b"=> ", 5)
            print("Loading the RAM image through the monitor hart.", flush=True)
            # Core 0 is the excluded S7 monitor, parked by firmware. Program-
            # buffer access works; this chip has no usable debug system-bus
            # access. Resume it on normal and handled load-error paths.
            script = monitor_load_script(snapshot, IMAGE_LOAD)
            # Upload evidence: results/rv64/cedar-20261105/native-usb-hid-1.openocd.log.
            # Budget conservatively for larger embedded native modules.
            jtag(script, 30 + len(payload) / 16384, resume_on_failure=True)
            if initrd_snapshot is not None:
                jtag(monitor_load_script(initrd_snapshot, INITRD_LOAD, verify=True),
                     30 + 2 * len(bundle) / 16384, resume_on_failure=True)
                print(f"RAM initrd verified; SHA256 {hashlib.sha256(bundle).hexdigest()}", flush=True)
            write(b"\r"); until(b"=> ", 5)
            command("pci enum")
            loaded = command("fatload mmc 0:3 0x88000000 /hifive-unmatched-a00.dtb")
            count = re.search(rb"([0-9]+) bytes read", loaded)
            if count is None: raise RuntimeError("stock DTB not loaded")
            install_private_seed(config, int(count[1]), debug)
            print("Fresh per-boot entropy installed in RAM DTB.", flush=True)
            result = command(f"crc32 0x84000000 {len(payload):x}")
            crc = re.search(rb"==>\s*([0-9a-fA-F]{8})", result)
            if not crc:
                raise RuntimeError("RAM payload CRC32 response incomplete; not booting")
            if int(crc[1], 16) != binascii.crc32(payload) & 0xffffffff:
                raise RuntimeError("RAM payload CRC32 mismatch; not booting")
            print(f"RAM image verified; SHA256 {hashlib.sha256(payload).hexdigest()}", flush=True)
            if bundle is not None:
                command("setenv initrd_high ffffffffffffffff")  # RAM environment only; never saveenv.
            write(boot_command(None if bundle is None else len(bundle)).encode("ascii") + b"\r")
            marker = args.expect.encode() if args.live else b"rv64: shutdown unavailable; halted (success)"
            output = until(marker, args.timeout)
            if args.expect.encode() not in output: raise RuntimeError("required native success marker missing")
            print("PASS: required native marker; system left running." if args.live else
                  "PASS: required native marker and successful halt.", flush=True)
        finally:
            os.close(fd)


if __name__ == "__main__":
    main()
