#!/usr/bin/env python3
"""Four logical units in the shape of a phone's, for qemu-test.sh, and the checks that nothing else on them changed.

make-luns.py DIR                  builds DIR/lun{0..3}.img, with DIR/fs.img as LUN 0's userdata
make-luns.py DIR verify           everything outside userdata is as built
make-luns.py DIR userdata-blocks  prints userdata's size in blocks
make-luns.py DIR extract          copies userdata to DIR/after.img, for e2fsck
make-luns.py DIR restore          copies DIR/after.img back
make-luns.py DIR hash             remembers the images as they are
make-luns.py DIR unchanged        every byte of them, userdata too, is as remembered
"""
import hashlib
import json
import os
import struct
import sys
import uuid
import zlib

BLOCK = 4096  # What QEMU's UFS logical units have, as does a phone.
ENTRY_BYTES = 128
ENTRIES = 128
TABLE_BLOCKS = (ENTRIES * ENTRY_BYTES + BLOCK - 1) // BLOCK
FIRST = 2 + TABLE_BLOCKS
LINUX = uuid.UUID("0FC63DAF-8483-4772-8E79-3D69D8477DE4")


def table(partitions):
    entries = b""
    for name, first, last in partitions:
        entries += LINUX.bytes_le + uuid.uuid4().bytes_le + struct.pack("<QQQ", first, last, 0) + name.encode("utf-16-le").ljust(72, b"\0")
    return entries.ljust(ENTRIES * ENTRY_BYTES, b"\0")


def image(path, blocks, partitions, contents=None):
    """A table in both places, and different random bytes in every block outside `contents`."""
    entries = table(partitions)
    backup_entries = blocks - 1 - TABLE_BLOCKS
    disk = uuid.uuid4().bytes_le

    def header(at, alternate, entries_at):
        fields = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, at, alternate, FIRST, backup_entries - 1, disk, entries_at, ENTRIES, ENTRY_BYTES, zlib.crc32(entries))
        return fields[:16] + struct.pack("<I", zlib.crc32(fields)) + fields[20:]

    with open(path, "wb") as out:
        out.truncate(blocks * BLOCK)
        out.seek(0)
        out.write(os.urandom(blocks * BLOCK))
        out.seek(BLOCK)
        out.write(header(1, blocks - 1, 2).ljust(BLOCK, b"\0"))
        out.write(entries.ljust(TABLE_BLOCKS * BLOCK, b"\0"))
        out.seek(backup_entries * BLOCK)
        out.write(entries.ljust(TABLE_BLOCKS * BLOCK, b"\0"))
        out.write(header(blocks - 1, 1, backup_entries).ljust(BLOCK, b"\0"))
        for name, first, last in partitions:
            if contents and name in contents:
                with open(contents[name], "rb") as source:
                    data = source.read()
                assert len(data) == (last - first + 1) * BLOCK
                out.seek(first * BLOCK)
                out.write(data)


def userdata_range(directory):
    with open(os.path.join(directory, "layout.json")) as layout:
        return json.load(layout)["userdata"]


def regions(directory):
    """(file, start, end) for everything the driver must never write."""
    first, last = userdata_range(directory)
    size = os.path.getsize(os.path.join(directory, "lun0.img"))
    yield "lun0.img", 0, first * BLOCK
    yield "lun0.img", (last + 1) * BLOCK, size
    for lun in (1, 2, 3):
        name = f"lun{lun}.img"
        yield name, 0, os.path.getsize(os.path.join(directory, name))


def digest(directory, name, start, end):
    hasher = hashlib.sha256()
    with open(os.path.join(directory, name), "rb") as data:
        data.seek(start)
        left = end - start
        while left:
            piece = data.read(min(left, 1 << 20))
            hasher.update(piece)
            left -= len(piece)
    return hasher.hexdigest()


def build(directory):
    fs = os.path.join(directory, "fs.img")
    fs_blocks = os.path.getsize(fs) // BLOCK
    # The table's order and neighbours are what a parsing bug would hit: persist right before, more right after.
    first = FIRST + 2048 + 512
    last = first + fs_blocks - 1
    partitions = [("ssd", FIRST, FIRST + 7), ("persist", FIRST + 8, first - 1), ("userdata", first, last), ("misc", last + 1, last + 256), ("scratch", last + 257, last + 512)]
    image(os.path.join(directory, "lun0.img"), last + 1024, partitions, {"userdata": fs})
    image(os.path.join(directory, "lun1.img"), 4096, [("xbl_a", FIRST, 1000), ("xbl_config_a", 1001, 2000)])
    image(os.path.join(directory, "lun2.img"), 4096, [("abl_a", FIRST, 1000), ("tz_a", 1001, 2000), ("boot_a", 2001, 3000)])
    image(os.path.join(directory, "lun3.img"), 4096, [("modemst1", FIRST, 1000), ("modemst2", 1001, 2000), ("fsg", 2001, 3000)])
    with open(os.path.join(directory, "layout.json"), "w") as layout:
        json.dump({"userdata": [first, last]}, layout)
    with open(os.path.join(directory, "built.json"), "w") as built:
        json.dump([digest(directory, *region) for region in regions(directory)], built)


def main():
    directory = sys.argv[1]
    action = sys.argv[2] if len(sys.argv) > 2 else "build"
    if action == "build":
        build(directory)
    elif action == "verify":
        with open(os.path.join(directory, "built.json")) as built:
            expected = json.load(built)
        found = [digest(directory, *region) for region in regions(directory)]
        for region, want, have in zip(regions(directory), expected, found):
            if want != have:
                sys.exit(f"changed outside userdata: {region}")
        print(f"make-luns: {len(found)} regions outside userdata unchanged")
    elif action == "userdata-blocks":
        first, last = userdata_range(directory)
        print(last - first + 1)
    elif action == "extract":
        first, last = userdata_range(directory)
        with open(os.path.join(directory, "lun0.img"), "rb") as lun, open(os.path.join(directory, "after.img"), "wb") as out:
            lun.seek(first * BLOCK)
            out.write(lun.read((last - first + 1) * BLOCK))
    elif action == "restore":
        first, _ = userdata_range(directory)
        with open(os.path.join(directory, "lun0.img"), "r+b") as lun, open(os.path.join(directory, "after.img"), "rb") as source:
            lun.seek(first * BLOCK)
            lun.write(source.read())
    elif action in ("hash", "unchanged"):
        names = [f"lun{lun}.img" for lun in range(4)]
        found = {name: digest(directory, name, 0, os.path.getsize(os.path.join(directory, name))) for name in names}
        path = os.path.join(directory, "whole.json")
        if action == "hash":
            with open(path, "w") as whole:
                json.dump(found, whole)
        else:
            with open(path) as whole:
                if json.load(whole) != found:
                    sys.exit("a read-only boot changed something")
            print("make-luns: read-only boot changed no byte")
    else:
        sys.exit(f"no action {action}")


main()
