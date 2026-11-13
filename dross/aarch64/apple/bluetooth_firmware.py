"""The BCM4387 Bluetooth firmware module (`bluetooth-4387.bin`) apple-pcie-link loads with --bluetooth.

Built from the Hokkaido (J413) files in macOS's /usr/share/firmware/bluetooth for stepping C2 and
module vendor USI, which hallow's OTP reports. Layout: `DBLUE001`, entry count, (kind, offset, length)
triples, data. Kinds: 1 the firmware (`.bin`), 2 the PTB table (`.ptb`). The device address and
calibration come from the device tree.
"""
import hashlib
from pathlib import Path
import struct

SOURCE = Path('/usr/share/firmware/bluetooth')
# Asahi's name for this pair is brcmbt4387c2-apple,hokkaido-u.{bin,ptb}.
PATTERNS = {1: 'BCM4387C2_*_PCIE_macOS_HokkaidoES2_*_USI_*.bin', 2: 'BCM4387C2_*_PCIE_macOS_HokkaidoES2_*_USI_*.ptb'}


def module(source=SOURCE):
    """Return (bytes, record); the record names each source file with its size and SHA-256."""
    parts, record = {}, {}
    for kind, pattern in PATTERNS.items():
        found = sorted(Path(source).glob(pattern))
        if len(found) != 1:
            raise ValueError(f'expected one file matching {pattern} in {source}, found {len(found)}')
        parts[kind] = found[0].read_bytes()
        record[found[0].name] = {'bytes': len(parts[kind]), 'sha256': hashlib.sha256(parts[kind]).hexdigest()}
    header = bytearray(b'DBLUE001' + struct.pack('<I', len(parts)))
    offset = 12 + 12 * len(parts)
    data = bytearray()
    for kind, blob in parts.items():
        header += struct.pack('<III', kind, offset + len(data), len(blob))
        data += blob
        data += bytes(-len(data) % 16)
    return bytes(header + data), record
