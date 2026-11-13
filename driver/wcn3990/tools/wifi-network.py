#!/usr/bin/env python3
"""Run an image build for one network from ~/.config/dross/wifi-test-networks.conf.

Each line of the file is SSID<TAB>passphrase. The named SSID must be present
with a WPA2 passphrase (8-63 printable ASCII characters). The build gets the
SSID as DROSS_WIFI_SSID; the passphrase is checked but not passed on, printed
or written anywhere. Usage:
    wifi-network.py SSID -- COMMAND [ARGS...]
"""
import os, sys
from pathlib import Path

CONF = Path.home() / '.config/dross/wifi-test-networks.conf'


def main():
    if len(sys.argv) < 4 or sys.argv[2] != '--':
        raise SystemExit(__doc__)
    ssid, command = sys.argv[1], sys.argv[3:]
    found = None
    for line in CONF.read_text().splitlines():
        if not line.strip():
            continue
        name, sep, secret = line.partition('\t')
        if sep and name == ssid:
            found = secret
            break
    if found is None:
        raise SystemExit(f'{ssid!r} is not in {CONF}')
    if not 8 <= len(found) <= 63 or not all(0x20 <= ord(c) < 0x7f for c in found):
        raise SystemExit(f'{ssid!r}: passphrase is not 8-63 printable ASCII characters')
    del found
    if not 1 <= len(ssid.encode()) <= 32:
        raise SystemExit('SSID must be 1-32 bytes')
    print(f'wifi-network: {ssid} (passphrase present, not used by this build)', file=sys.stderr)
    os.execvpe(command[0], command, dict(os.environ, DROSS_WIFI_SSID=ssid))


if __name__ == '__main__':
    main()
