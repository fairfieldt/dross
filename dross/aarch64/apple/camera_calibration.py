#!/usr/bin/env python3
"""The IMX558 calibration file (`isp-imx558.dat`) apple-isp gives the camera firmware.

macOS keeps each sensor's calibration ("set file") inside its camera daemon, /usr/sbin/appleh13camerad, at a
4 KiB boundary: eight big-endian words, the first a magic naming sensor and revision. This finds J413's
(IMX558, magic 0x19210106, 0xad40 bytes), as Asahi's asahi_firmware/isp.py does. The file stays out of git;
its SHA-256 is recorded with each image.
"""
import hashlib
from pathlib import Path
import struct
import sys

SOURCE = Path('/usr/sbin/appleh13camerad')
MAGIC = 0x19210106
BYTES = 0xad40


def header_ok(words):
    return (words[2] == 0 and words[3] == 0 and words[4] and words[4] & 0xff000000 == words[4]
            and words[5] and words[5] & 0xffff0000 == words[5] and words[6] == 0 and words[7] == 0x3c00000)


def calibration(source=SOURCE):
    """Return (bytes, record). Raises ValueError unless exactly one distinct file with the magic is found."""
    data = Path(source).read_bytes()
    found = {}
    for offset in range(0, len(data) - 32, 0x1000):
        words = struct.unpack_from('>8L', data, offset)
        if words[0] == MAGIC and header_ok(words) and offset + BYTES <= len(data):
            blob = data[offset:offset + BYTES]
            found.setdefault(hashlib.sha256(blob).hexdigest(), (offset, blob))
    if len(found) != 1:
        raise ValueError(f'{source}: {len(found)} distinct IMX558 calibration files, expected one')
    (digest, (offset, blob)), = found.items()
    return blob, {'source': str(source), 'source_sha256': hashlib.sha256(data).hexdigest(), 'offset': offset,
                  'magic': f'{MAGIC:#x}', 'bytes': len(blob), 'sha256': digest}


if __name__ == '__main__':
    blob, record = calibration(*map(Path, sys.argv[1:2]))
    print(record)
