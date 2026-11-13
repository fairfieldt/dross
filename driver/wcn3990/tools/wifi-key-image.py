#!/usr/bin/env python3
"""Make the bootable image for the WPA2 handshake from a recorded build.

capture-rfsa-image.py records a build that holds no secret. This tool then
derives the PMK on the host (PBKDF2-HMAC-SHA1(passphrase, SSID, 4096, 32),
IEEE 802.11-2020 J.4) from ~/.config/dross/wifi-test-networks.conf
(SSID<TAB>passphrase), writes the network key module (magic "DRWK", version 1,
SSID length, SSID, PMK; see src/wifi_key.rs) and rebuilds the boot image from
the recorded build's inputs plus that module, with
'@module/wifikey=firmware/wifikey' added to the checker's arguments.

The passphrase and PMK are never printed or logged. The module file and the
packed bundle that contains it are deleted after the image is built. The
resulting image, which contains the PMK, must stay under target/ and must not
be hashed into results/. Usage:
    wifi-key-image.py SSID BASE_OUT FINAL_OUT
"""
import hashlib, os, subprocess, sys
from pathlib import Path

CONF = Path.home() / '.config/dross/wifi-test-networks.conf'
ROOT = Path(__file__).resolve().parents[3]


def passphrase(ssid):
    for line in CONF.read_text().splitlines():
        name, sep, secret = line.partition('\t')
        if sep and name == ssid:
            return secret
    raise SystemExit(f'{ssid!r} is not in {CONF}')


def main():
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    ssid, base, final = sys.argv[1], Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve()
    if 'target' not in final.parts:
        raise SystemExit('FINAL_OUT must be under a target/ directory')
    raw = ssid.encode()
    if not 1 <= len(raw) <= 32:
        raise SystemExit('SSID must be 1-32 bytes')
    secret = passphrase(ssid)
    if not 8 <= len(secret) <= 63 or not all(0x20 <= ord(c) < 0x7f for c in secret):
        raise SystemExit('passphrase is not 8-63 printable ASCII characters')
    pmk = hashlib.pbkdf2_hmac('sha1', secret.encode(), raw, 4096, 32)
    del secret
    final.mkdir(parents=True, exist_ok=True)
    module = final / 'wifikey'
    fd = os.open(module, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, 'wb') as f:
        f.write(b'DRWK' + bytes([1, len(raw)]) + raw + pmk)
    del pmk
    config = (base / 'input.conf').read_text()
    anchor = '@module/bdwlan=firmware/bdwlan'
    if config.count(anchor) != 1:
        raise SystemExit('base input.conf has no single bdwlan module argument')
    (final / 'input.conf').write_text(config.replace(anchor, anchor + ' @module/wifikey=firmware/wifikey'))
    cmd = [sys.executable, 'phone/build_enchilada.py', '--stock-dtb', base / 'stock-input.dtb',
           '--mainline-dtb', base / 'mainline-input.dtb', '--out', final, '--config', final / 'input.conf',
           '--module', f'rfsa={base / "rfsa-check.elf"}', '--module', f'mba={base / "mba.mbn"}',
           '--module', f'modem={base / "modem.bundle"}', '--module', f'wlan={base / "wlanmdsp.mbn"}',
           '--module', f'bdwlan={base / "bdwlan.bundle"}', '--module', f'wifikey={module}', '--probe-watchdog']
    env = dict(os.environ, CARGO_NET_OFFLINE='true', DROSS_WIFI_SSID=ssid)
    try:
        with (final / 'build.log').open('w') as log:
            subprocess.run([str(c) for c in cmd], cwd=ROOT / 'dross', env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    finally:
        module.unlink(missing_ok=True)
        (final / 'native.bundle').unlink(missing_ok=True)
    image = final / 'dross-enchilada.img'
    print(f'{image} {image.stat().st_size} bytes (contains the network key; keep under target/)')


if __name__ == '__main__':
    main()
