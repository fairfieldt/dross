#!/usr/bin/env python3
"""Reset a powered Unmatched through JTAG, load a RAM image, verify and boot.

The image comes over the network unless --jtag-upload is given; see netboot.py.
The original microSD firmware/DTB and exclusive access to both FTDI channels
are required. No disk, flash, persistent U-Boot environment, or GPIO is written.
"""
import argparse
import binascii
import hashlib
from pathlib import Path
import re
import subprocess
import struct
import stat
import time

from private_dtb import install_private_seed
from fdt_entropy import MAX_DTB
from boot_time import install_boot_time
import netboot
from netboot import marker_received  # noqa: F401 (tested here)


def tcl_path(path):
    value = str(path.resolve())
    if any(c in value for c in "{}\\\r\n"):
        raise ValueError("image path contains unsupported Tcl characters")
    return "{" + value + "}"


IMAGE_LOAD = 0x84000000
IMAGE_RUN = 0x80200000
DTB_LOAD = 0x88000000
INITRD_LOAD = 0x90000000
# Below where the network U-Boot relocates itself, 0xfe761ed0 in its bdinfo.
MAX_INITRD = 1024 * 1024 * 1024
RESUME_MONITOR = "init; targets riscv.cpu0; resume; shutdown"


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
            raise ValueError("initrd must be nonempty and at most 1 GiB")
        ranges.append(("initrd", INITRD_LOAD, INITRD_LOAD + initrd_size))
    for i, (name, start, end) in enumerate(ranges):
        for other, lo, hi in ranges[i + 1:]:
            if start < hi and lo < end:
                raise ValueError(f"overlapping RAM ranges: {name} and {other}")


def validate_bundle(bundle):
    # Native bundle ABI: kernel/platform/rv64/boot.rs and rv64/pack.py.
    if not 4096 <= len(bundle) <= MAX_INITRD or len(bundle) % 4096 or bundle[:8] != b'DROSSRV1':
        raise ValueError("expected a page-aligned native initrd module bundle, at most 1 GiB")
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


def lasts(path):
    """Whether a file will still be there later: /tmp empties and target/ may be deleted at any time."""
    resolved = path.resolve()
    return not ("target" in resolved.parts or resolved.is_relative_to("/tmp")
                or resolved.is_relative_to("/private/tmp") or resolved.is_relative_to("/var/folders")
                or resolved.is_relative_to("/private/var/folders"))


def evidence_paths(log, initrd=False):
    paths = [log, log.with_suffix('.Image'), log.with_suffix('.openocd.log')]
    if initrd:
        paths.append(log.with_suffix('.initrd'))
    paths.append(log.with_suffix('.server.log'))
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
        raise ValueError("initrd must be nonempty and at most 1 GiB")
    return f"booti 0x84000000 0x90000000:{initrd_size:x} 0x88000000"


def jtag_upload(console, jtag, config, debug, snapshot, payload, initrd_snapshot, bundle):
    print("Loading the RAM image through the monitor hart.", flush=True)
    # Core 0 is the excluded S7 monitor, parked by firmware. Program-
    # buffer access works; this chip has no usable debug system-bus
    # access. Resume it on normal and handled load-error paths.
    script = monitor_load_script(snapshot, IMAGE_LOAD)
    # Upload evidence: results/rv64/cedar-20261105/native-usb-hid-1.openocd.log.
    # Budget conservatively for larger embedded native modules.
    # JTAG rates vary widely between runs (64 s failed:
    # results/rv64-pci-assign-20261106/gpu-assign-a-run.log).
    jtag(script, 120 + len(payload) / 2048, resume_on_failure=True)
    if initrd_snapshot is not None:
        jtag(monitor_load_script(initrd_snapshot, INITRD_LOAD, verify=True),
             30 + 2 * len(bundle) / 16384, resume_on_failure=True)
        print(f"RAM initrd verified; SHA256 {hashlib.sha256(bundle).hexdigest()}", flush=True)
    console.write(b"\r"); console.until(b"=> ", 5)
    console.command("pci enum")
    loaded = console.command("fatload mmc 0:3 0x88000000 /hifive-unmatched-a00.dtb")
    count = re.search(rb"([0-9]+) bytes read", loaded)
    if count is None: raise RuntimeError("stock DTB not loaded")
    install_private_seed(config, int(count[1]), debug)
    print("Fresh per-boot entropy installed in RAM DTB.", flush=True)
    result = console.command(f"crc32 0x84000000 {len(payload):x}")
    crc = re.search(rb"==>\s*([0-9a-fA-F]{8})", result)
    if not crc:
        raise RuntimeError("RAM payload CRC32 response incomplete; not booting")
    if int(crc[1], 16) != binascii.crc32(payload) & 0xffffffff:
        raise RuntimeError("RAM payload CRC32 mismatch; not booting")
    print(f"RAM image verified; SHA256 {hashlib.sha256(payload).hexdigest()}", flush=True)


def network_load(console, server, payload, bundle):
    # Here it takes 0.08 s; the new U-Boot would spend 1.9 s setting up the card first.
    # The DTB stays in RAM through the chainload.
    if b"bytes read" not in console.command("fatload mmc 0:3 0x88000000 /hifive-unmatched-a00.dtb"):
        raise RuntimeError("stock DTB not loaded")
    netboot.chain_to_stored_uboot(console)
    netboot.join_network(console, server)
    netboot.fetch(console, server, "Image", IMAGE_LOAD, payload)
    if bundle is not None:
        netboot.fetch(console, server, "initrd", INITRD_LOAD, bundle)
    console.command("pci enum")
    netboot.install_seed(console, DTB_LOAD)
    print("Fresh per-boot entropy installed in RAM DTB.", flush=True)
    # booti would otherwise leave a second copy of the seed where it relocates the DTB.
    # It warns about ~0, which is about unaligned DTBs; 0x88000000 is aligned.
    console.command("setenv fdt_high ffffffffffffffff")


def typed_session(console, lines):
    """Native readiness is already verified by main; preserve any test failure."""
    try:
        # A shell throws away input before its first prompt; pace like hands do.
        time.sleep(15)
        for line in lines:
            text, _, expected = line.partition("=>")
            for byte in text.encode() + b"\r":
                console.write(bytes([byte])); time.sleep(.02)
            console.until(expected.encode(), 60)
    except Exception:
        print("Typed check failed; attempting bounded normal Ctrl-D cleanup.", flush=True)
        try:
            console.write(b"\x04")
            console.until(b"rv64: shutdown unavailable; halted (success)", 60)
            print("Failure cleanup reached native success-halt; original check still failed.", flush=True)
        except Exception as cleanup:
            print(f"Failure cleanup incomplete: {cleanup!r}; caller recovery still required.", flush=True)
        raise
    # Do not retry a normal-stop failure: the caller owns recovery and safety checks.
    console.write(b"\x04")
    return console.until(b"rv64: shutdown unavailable; halted (success)", 60)


def main(attended_start=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--port", required=True, help="UART channel B, e.g. /dev/cu.usbserial-201201")
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--expect", required=True)
    parser.add_argument("--initrd", type=Path, help="seedless native module bundle, at most 1 GiB")
    parser.add_argument("--live", action="store_true", help="stop capture at the required marker and leave the native system running")
    parser.add_argument("--timeout", "--seconds", type=float, default=120, help="seconds from boot to the marker")
    parser.add_argument("--type", action="append", default=[], metavar="TEXT=>MARKER",
                        help="after --expect, type this line at the serial console and wait for its marker; then Ctrl-D ends the run")
    parser.add_argument("--jtag-upload", action="store_true", help="load over JTAG instead of the network, at about 40 KiB/s")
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
    if not args.jtag_upload:
        netboot.check_public(payload, "Image")
        if bundle is not None:
            netboot.check_public(bundle, "initrd")
    config = Path(__file__).with_name("unmatched.cfg")
    args.log.parent.mkdir(parents=True, exist_ok=True)
    # Identify what ran. A copy is only for what the JTAG upload reads, and a source that won't last.
    _, snapshot, jtag_log = outputs[:3]
    initrd_snapshot = outputs[3] if bundle is not None else None
    print(f"Image {args.image.resolve()} SHA256 {hashlib.sha256(payload).hexdigest()}", flush=True)
    if bundle is not None:
        print(f"initrd {args.initrd.resolve()} SHA256 {hashlib.sha256(bundle).hexdigest()}", flush=True)
    if args.jtag_upload or not lasts(args.image):
        with snapshot.open("xb") as out: out.write(payload)
    if bundle is not None and (args.jtag_upload or not lasts(args.initrd)):
        with initrd_snapshot.open("xb") as out: out.write(bundle)
    with args.log.open("xb") as log, jtag_log.open("xb") as debug, outputs[-1].open("xb") as server_log:
        console = server = None
        try:
            if not args.jtag_upload:
                files = {"Image": payload}
                if bundle is not None:
                    files["initrd"] = bundle
                server = netboot.ImageServer(files, server_log)
            console = netboot.Console(args.port, log)

            def jtag(script, timeout=120, resume_on_failure=False):
                run_jtag(config, debug, script, timeout, resume_on_failure)

            reset_at = time.monotonic()
            if attended_start is None:
                print("Resetting through JTAG; waiting for U-Boot.", flush=True)
                jtag("init; reset run; shutdown")
                console.start_of_boot(30)
            else:
                attended_start(console)
            banner = console.until(b"Hit any key to stop autoboot", 30)
            if attended_start is not None and not all(identity in banner for identity in
                    (b"U-Boot SPL ", b"SiFive HiFive Unmatched A00", b"SF105SZ211900033")):
                raise RuntimeError("unexpected board on attended cold start")
            console.write(b"\r"); console.until(b"=> ", 5)
            if args.jtag_upload:
                jtag_upload(console, jtag, config, debug, snapshot, payload, initrd_snapshot, bundle)
            else:
                network_load(console, server, payload, bundle)
            if bundle is not None:
                console.command("setenv initrd_high ffffffffffffffff")  # RAM environment only; never saveenv.
                epoch = install_boot_time(console, DTB_LOAD)
                print(f"Boot UTC epoch {epoch} verified in RAM DTB.", flush=True)
            print(f"Booting {time.monotonic() - reset_at:.1f} s after reset.", flush=True)
            console.write(boot_command(None if bundle is None else len(bundle)).encode("ascii") + b"\r")
            marker = args.expect.encode() if args.live or args.type else b"rv64: shutdown unavailable; halted (success)"
            output = console.until(marker, args.timeout)
            if args.type:
                output += typed_session(console, args.type)
            if args.expect.encode() not in output and not args.type: raise RuntimeError("required native success marker missing")
            print("PASS: required native marker; system left running." if args.live else
                  "PASS: required native marker and successful halt.", flush=True)
        finally:
            if console is not None:
                console.close()
            if server is not None:
                server.close()


if __name__ == "__main__":
    main()
