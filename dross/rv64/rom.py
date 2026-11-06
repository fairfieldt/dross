#!/usr/bin/env python3
"""Extract one complete rv-gpu ROM capture, checking offsets and CRC32."""
import argparse
import binascii
import hashlib
from pathlib import Path
import re


def extract(log):
    output = bytearray()
    size = checksum = None
    finished = False
    for line in log.splitlines():
        marker = re.search(rb"\brv-gpu: ROM (.+)", line)
        if not marker:
            continue
        record = marker[1]
        begin = re.fullmatch(rb"BEGIN ([0-9]+) ([0-9a-f]{8})", record)
        end = re.fullmatch(rb"END ([0-9a-f]{8})", record)
        chunk = re.fullmatch(rb"([0-9a-f]{6}) ([0-9a-f]+)", record)
        if begin:
            if size is not None:
                raise ValueError("multiple ROM captures; use a separate log per boot")
            size, checksum = int(begin[1]), int(begin[2], 16)
            if not 512 <= size <= 128 * 1024 or size % 512:
                raise ValueError("invalid ROM capture size")
        elif end:
            if size is None or finished or len(output) != size:
                raise ValueError("unexpected or incomplete ROM end")
            if int(end[1], 16) != checksum or binascii.crc32(output) & 0xffffffff != checksum:
                raise ValueError("ROM capture CRC32 mismatch")
            finished = True
        elif chunk:
            if size is None or finished or int(chunk[1], 16) != len(output):
                raise ValueError("missing, repeated or out-of-order ROM chunk")
            if len(chunk[2]) != min(32, size - len(output)) * 2 or len(output) >= size:
                raise ValueError("invalid ROM chunk length")
            output.extend(bytes.fromhex(chunk[2].decode("ascii")))
        else:
            raise ValueError("malformed ROM capture record")
    if not finished:
        raise ValueError("no complete ROM capture")
    return bytes(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    output = extract(args.log.read_bytes())
    # Never overwrite a previously captured firmware image.
    with args.output.open("xb") as destination:
        destination.write(output)
    print(f"{args.output}: {len(output)} bytes; SHA256 {hashlib.sha256(output).hexdigest()}")


if __name__ == "__main__":
    main()
