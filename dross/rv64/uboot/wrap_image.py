#!/usr/bin/env python3
"""Prefix a U-Boot proper binary with a RISC-V boot Image header.

Stock U-Boot's `go` passes argc and argv, but U-Boot proper's start.S wants the
SBI handoff of hart ID and FDT, which only `booti` gives it. The header's first
instruction jumps over the 4 KiB header to CONFIG_TEXT_BASE, 0x80201000.
"""
import argparse
from pathlib import Path
import struct

HEADER_SIZE = 0x1000
TEXT_OFFSET = 0x200000
JUMP_OVER_HEADER = 0x0000106f  # jal x0, +0x1000


def wrap(body):
    # booti moves image_size bytes to RAM base + text_offset; U-Boot relocates
    # itself from there, so bss and stack need no room here.
    header = bytearray(HEADER_SIZE)
    struct.pack_into('<IIQQ', header, 0, JUMP_OVER_HEADER, 0, TEXT_OFFSET, HEADER_SIZE + len(body))
    header[48:56] = b'RISCV\0\0\0'
    header[56:60] = b'RSC\x05'
    return bytes(header) + body


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('body', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    args.output.write_bytes(wrap(args.body.read_bytes()))


if __name__ == '__main__':
    main()
