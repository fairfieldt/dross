"""The BCM4387 firmware module (`wifi-4387.bin`) apple-pcie-link loads in Wi-Fi mode.

Built from the hokkaido files in macOS's /usr/share/firmware/wifi (the TPHN/u/4.7
module hallow reports). Layout: `DWIFI001`, entry count, (kind, offset, length)
triples, data. Kinds: 1 code, 2 NVRAM (normalized), 3 CLM, 4 txcap; optional
5 calibration, 6 MAC and 7 test credentials, which the device tree and the
device's own network store normally supply instead.
"""
import hashlib
from pathlib import Path
import struct

SOURCE = Path('/usr/share/firmware/wifi/C-4387__s-C2')
FILES = {1: 'maldives.trx', 2: 'P-hokkaido_M-TPHN_V-u__m-4.7.txt', 3: 'hokkaido.clmb', 4: 'hokkaido.txcb'}
LABELS = {**FILES, 5: 'calibration', 6: 'mac', 7: 'credentials', 8: 'schedule'}


def normalize_nvram(text):
    """key=value lines without comments or blank lines; whitespace around key and value removed."""
    lines = []
    for raw in text.decode('ascii').splitlines():
        line = raw.strip()
        if not line or line.startswith('#'):
            continue
        if '=' not in line:
            raise ValueError('NVRAM line without =: ' + line)
        key, value = line.split('=', 1)
        lines.append(key.strip() + '=' + value.strip())
    return ('\n'.join(lines) + '\n').encode()


def module(source=SOURCE, extra=None):
    """Return (bytes, record). `extra` maps kinds 5-7 to private bytes; the record names no secrets."""
    parts = {kind: (Path(source) / name).read_bytes() for kind, name in FILES.items()}
    parts[2] = normalize_nvram(parts[2])
    parts.update(extra or {})
    header = bytearray(b'DWIFI001' + struct.pack('<I', len(parts)))
    offset = 12 + 12 * len(parts)
    data = bytearray()
    for kind, blob in parts.items():
        header += struct.pack('<III', kind, offset + len(data), len(blob))
        data += blob
        data += bytes(-len(data) % 16)
    record = {LABELS[k]: {'bytes': len(v), 'sha256': hashlib.sha256(v).hexdigest()}
              for k, v in parts.items() if k not in (6, 7)}
    record['credentials'] = 7 in parts
    return bytes(header + data), record
