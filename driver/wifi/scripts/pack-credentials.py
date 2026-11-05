#!/usr/bin/env python3
"""Read private JSON on stdin and write a0600 DWFI bootstrap. Never echo input.
Required JSON fields: ssid, psk, country (US), channel (48).
Optional bssid: colon-separated address, or null for the strongest matching BSS.
Only the output file path is passed in argv.
"""
import json
import os
from pathlib import Path
import sys


def main():
    if len(sys.argv) != 2:
        raise ValueError
    raw = sys.stdin.buffer.read(4097)
    if len(raw) > 4096:
        raise ValueError
    profile = json.loads(raw)
    ssid = profile["ssid"].encode()
    psk = profile["psk"]
    if not isinstance(psk, str) or not 1 <= len(ssid) <= 32:
        raise ValueError
    if profile["country"] != "US" or profile["channel"] != 48:
        raise ValueError
    if len(psk) == 64:
        secret = bytes.fromhex(psk)
        if len(secret) != 32:
            raise ValueError
        kind = 2
    else:
        secret = psk.encode()
        if not 8 <= len(secret) <= 63 or b"\0" in secret:
            raise ValueError
        kind = 1
    address = profile.get("bssid")
    bssid = bytes.fromhex(address.replace(":", "")) if address else bytes(6)
    if len(bssid) != 6 or bssid[0] & 1:
        raise ValueError
    header = bytearray(20)
    header[:4] = b"DWFI"
    header[4:12] = bytes([1, kind]) + b"US" + bytes([48, len(ssid), len(secret), 0])
    header[12:18] = bssid
    out = Path(sys.argv[1])
    out.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    os.chmod(out.parent, 0o700)
    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(out, flags, 0o600)
    try:
        os.fchmod(descriptor, 0o600)
        with os.fdopen(descriptor, "wb", closefd=False) as file:
            file.write(header + ssid + secret)
    finally:
        os.close(descriptor)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        raise SystemExit("Could not write the private Wi-Fi bootstrap.") from None
