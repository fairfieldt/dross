#!/usr/bin/env python3
"""Load a RAM-only RV64 Image through U-Boot XMODEM, verify, and boot it.

Requires an idle U-Boot prompt, stock DTB on microSD partition 3, and exclusive
UART access. Does not write storage, firmware, or persistent U-Boot variables.
"""
import argparse
import binascii
import fcntl
import hashlib
import os
from pathlib import Path
import re
import select
import sys
import termios
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("port")
    p.add_argument("image", type=Path)
    p.add_argument("--log", type=Path, required=True)
    p.add_argument("--expect", required=True, help="required native console success marker")
    args = p.parse_args()
    payload = args.image.read_bytes()
    if not 64 <= len(payload) <= 32 * 1024 * 1024 or payload[48:56] != b"RISCV\0\0\0":
        raise ValueError("expected a flat RISC-V boot Image, at most 32 MiB")
    args.log.parent.mkdir(parents=True, exist_ok=True)
    # Refuse to overwrite evidence from an earlier attempt.
    with args.log.open("xb") as log:
        fd = os.open(args.port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            fcntl.ioctl(fd, termios.TIOCEXCL)
            attrs = termios.tcgetattr(fd)
            attrs[0] = attrs[1] = attrs[3] = 0
            attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            attrs[4] = attrs[5] = termios.B115200
            attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
            termios.tcsetattr(fd, termios.TCSANOW, attrs)

            def write(data):
                data = memoryview(data)
                while data:
                    if not select.select([], [fd], [], 5)[1]:
                        raise TimeoutError("UART write")
                    try:
                        data = data[os.write(fd, data):]
                    except BlockingIOError:
                        pass

            def read(timeout, length=65536):
                if not select.select([fd], [], [], timeout)[0]:
                    return b""
                return os.read(fd, length)

            def until(marker, timeout, failfast=False):
                end = time.monotonic() + timeout
                result = b""
                while time.monotonic() < end:
                    data = read(min(.25, end - time.monotonic()))
                    if data:
                        log.write(data); log.flush()
                        sys.stdout.write(data.decode(errors="replace")); sys.stdout.flush()
                        result += data
                        if failfast and any(failure in result for failure in
                                            (b"panic:", b"panic on cpu", b"halted (failure)")):
                            raise RuntimeError("native payload failed; partial UART transcript retained")
                        if marker in result:
                            return result
                raise TimeoutError(f"waiting for {marker!r}")

            def command(text, timeout=15):
                write(text.encode() + b"\r")
                return until(b"=> ", timeout)

            write(b"\r")
            until(b"=> ", 5)
            command("pci enum", 30)
            result = command("fatload mmc 0:3 0x88000000 /hifive-unmatched-a00.dtb")
            if b"bytes read" not in result:
                raise RuntimeError("stock DTB was not loaded")
            write(b"loadx 0x84000000\r")
            # Consume the text banner through its trailing newline before
            # interpreting the receiver's 'C' (CRC request) as protocol data.
            until(b"115200 bps...\r\n", 10)
            end = time.monotonic() + 15
            while time.monotonic() < end:
                if read(.5, 1) == b"C": break
            else: raise TimeoutError("XMODEM CRC request")

            def response(timeout):
                end = time.monotonic() + timeout
                while time.monotonic() < end:
                    value = read(.25, 1)
                    if value in (b"\x06", b"\x15", b"\x18"):
                        return value
                return b""

            total = (len(payload) + 1023) // 1024
            report_at = time.monotonic()
            for block in range(total):
                number = (block + 1) & 255
                data = payload[block * 1024:(block + 1) * 1024].ljust(1024, b"\x1a")
                crc = binascii.crc_hqx(data, 0)
                packet = bytes([2, number, number ^ 255]) + data + crc.to_bytes(2, "big")
                for attempt in range(10):
                    write(packet)
                    answer = response(10)
                    if answer == b"\x06": break
                    if answer == b"\x18": raise RuntimeError("receiver cancelled XMODEM")
                else:
                    write(b"\x18\x18")
                    raise TimeoutError(f"XMODEM block {block + 1}")
                if time.monotonic() >= report_at:
                    print(f"\nXMODEM {block + 1}/{total} blocks", flush=True)
                    report_at = time.monotonic() + 10
            for attempt in range(10):
                write(b"\x04")
                if response(10) == b"\x06": break
            else: raise TimeoutError("XMODEM end of file")
            until(b"=> ", 15)
            result = command(f"crc32 0x84000000 {len(payload):x}")
            expected = binascii.crc32(payload) & 0xffffffff
            found = re.search(rb"==>\s*([0-9a-fA-F]{8})", result)
            if not found or int(found[1], 16) != expected:
                raise RuntimeError("RAM payload CRC32 mismatch; not booting")
            print(f"Verified {len(payload)} bytes; SHA256 {hashlib.sha256(payload).hexdigest()}", flush=True)
            write(b"booti 0x84000000 - 0x88000000\r")
            until(args.expect.encode(), 120, failfast=True)
            print("\nRequired native marker received.", flush=True)
        finally:
            os.close(fd)


if __name__ == "__main__":
    main()
