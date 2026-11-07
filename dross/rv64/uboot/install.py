#!/usr/bin/env python3
"""Store the network U-Boot in the card's reserved raw blocks, from stock U-Boot.

Writes only LBA netboot.CARD_LBA onward, and stops unless those blocks are blank or
hold an earlier copy. Saves what was there first, reads the write back, and checks
that the GPT copies didn't change. Run under the board lock.
"""
import argparse
import binascii
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import netboot  # noqa: E402

# LBA and block count of each GPT copy; the card ends at block 62333951.
GPT_COPIES = ((0, 34), (62333919, 33))
SCRATCH = 0x90000000


def blocks_for(size):
    return (size + netboot.BLOCK - 1) // netboot.BLOCK


def check_range(lba, count):
    if count <= 0 or lba < netboot.CARD_FIRST or lba + count > netboot.CARD_END:
        raise ValueError(f"blocks {lba}+{count} are outside the reserved range")


def may_overwrite(existing):
    # An earlier copy is a boot Image with this project's stage at the front.
    return not any(existing) or existing[48:56] == b"RISCV\0\0\0"


def board_crc(console, address, size):
    found = re.search(rb"==>\s*([0-9a-fA-F]{8})", console.command(f"crc32 0x{address:x} {size:x}", 60))
    if found is None:
        raise RuntimeError("no CRC from the board")
    return int(found[1], 16)


def read_blocks(console, address, lba, count):
    if b"read: OK" not in console.command(f"mmc read 0x{address:x} {lba:x} {count:x}", 120):
        raise RuntimeError(f"could not read LBA {lba}")


def gpt_crcs(console):
    crcs = []
    for lba, count in GPT_COPIES:
        read_blocks(console, SCRATCH, lba, count)
        crcs.append(board_crc(console, SCRATCH, count * netboot.BLOCK))
    return crcs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--port", required=True)
    parser.add_argument("--lba", type=int, default=netboot.CARD_LBA)
    parser.add_argument("--evidence", type=Path, required=True, help="new directory for the transcript and saved blocks")
    args = parser.parse_args()
    image = args.image.read_bytes()
    count = blocks_for(len(image))
    lba = args.lba
    check_range(lba, count)
    args.evidence.mkdir(parents=True)
    config = Path(__file__).resolve().parent.parent / "unmatched.cfg"
    saved = args.evidence / "blocks-before.bin"

    def jtag(script):
        subprocess.run(["openocd", "-f", str(config), "-c", script], check=True, timeout=120,
                       stdout=debug, stderr=subprocess.STDOUT)

    def monitor(action):
        jtag("init; targets riscv.cpu0; halt; " + action + "; resume; shutdown")

    with (args.evidence / "install.log").open("xb") as log, (args.evidence / "openocd.log").open("xb") as debug:
        console = netboot.Console(args.port, log)
        try:
            jtag("init; reset run; shutdown")
            console.start_of_boot(30)
            console.until(b"Hit any key to stop autoboot", 30)
            console.write(b"\r"); console.until(b"=> ", 5)
            console.command("mmc dev 0")
            console.command("mmc part")
            before = gpt_crcs(console)
            read_blocks(console, SCRATCH, lba, count)
            existing_crc = board_crc(console, SCRATCH, count * netboot.BLOCK)
            monitor(f"dump_image {{{saved.resolve()}}} 0x{SCRATCH:x} {count * netboot.BLOCK}")
            console.write(b"\r"); console.until(b"=> ", 5)
            existing = saved.read_bytes()
            if binascii.crc32(existing) & 0xffffffff != existing_crc:
                raise RuntimeError("saved blocks don't match the board's CRC")
            if not may_overwrite(existing):
                raise RuntimeError(f"LBA {lba} holds other data; not writing. Saved in {saved}")
            monitor(f"load_image {{{args.image.resolve()}}} 0x{netboot.UBOOT_LOAD:x} bin")
            console.write(b"\r"); console.until(b"=> ", 5)
            crc = binascii.crc32(image) & 0xffffffff
            if board_crc(console, netboot.UBOOT_LOAD, len(image)) != crc:
                raise RuntimeError("upload CRC mismatch; card not written")
            if b"written: OK" not in console.command(f"mmc write 0x{netboot.UBOOT_LOAD:x} {lba:x} {count:x}", 120):
                raise RuntimeError("card write failed; check the range by hand")
            read_blocks(console, SCRATCH, lba, count)
            if board_crc(console, SCRATCH, len(image)) != crc:
                raise RuntimeError("card readback mismatch")
            if gpt_crcs(console) != before:
                raise RuntimeError("GPT copies changed; needs a person")
        finally:
            console.close()
    print(f"UBOOT_SIZE = {len(image)}\nUBOOT_CRC32 = 0x{crc:08x}\nblocks {lba}..{lba + count - 1}")


if __name__ == "__main__":
    main()
