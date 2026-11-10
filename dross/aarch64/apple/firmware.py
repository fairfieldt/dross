#!/usr/bin/env python3
"""Extract local J413 trackpad firmware from the matching Apple 13.5 IPSW using ranged reads."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import plistlib
import sys
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[2]
INSTALLER = 'e93743d52178b3e26e428fa05174ef549abf30cb'
IPSW = 'https://updates.cdn-apple.com/2023SummerFCS/fullrestores/032-69606/D3E05CDF-E105-434C-A4A1-4E3DC7668DD0/UniversalMac_13.5_22G74_Restore.ipsw'
FIRMWARE_SHA256 = 'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT / 'target/apple-m2-firmware')
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('This extraction uses macOS libcompression for the Apple firmware payload.')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    vendor = out / 'installer'
    (vendor / 'asahi_firmware').mkdir(parents=True, exist_ok=True)
    paths = ['src/util.py', 'src/urlcache.py', 'LICENSE',
             *['asahi_firmware/' + name + '.py' for name in ['multitouch', 'core', 'cpio', 'asn1', 'img4']]]

    def fetch(path):
        url = f'https://raw.githubusercontent.com/AsahiLinux/asahi-installer/{INSTALLER}/{path}'
        data = urllib.request.urlopen(url, timeout=30).read()
        destination = vendor / (path.removeprefix('src/'))
        destination.write_bytes(data)
        return path, hashlib.sha256(data).hexdigest()

    with ThreadPoolExecutor(max_workers=4) as pool:
        sources = dict(pool.map(fetch, paths))
    (vendor / 'asahi_firmware/__init__.py').write_text('')
    sys.path.insert(0, str(vendor))
    from urlcache import URLCache
    from asahi_firmware.multitouch import load_plist_xml, plist_to_bin_trackpad
    from asahi_firmware.img4 import img4p_extract
    URLCache.MAX_READAHEAD = 1
    URLCache.MIN_READAHEAD = 1
    cache = URLCache(IPSW)
    try:
        with zipfile.ZipFile(cache) as archive:
            manifest = plistlib.loads(archive.read('BuildManifest.plist'))
            entries = [identity['Manifest']['Multitouch'] for identity in manifest['BuildIdentities']
                       if identity['Info']['DeviceClass'] == 'j413ap']
            if not entries or any(entry['Digest'] != entries[0]['Digest'] for entry in entries):
                raise RuntimeError('Missing or inconsistent J413 firmware identity')
            entry = entries[0]
            component = archive.read(entry['Info']['Path'])
        expected = entry['Digest']
        algorithm = {20: 'sha1', 32: 'sha256', 48: 'sha384'}[len(expected)]
        if hashlib.new(algorithm, component).digest() != expected:
            raise RuntimeError('Apple component manifest digest mismatch')
        kind, xml = img4p_extract(component)
        if kind != 'mtfw':
            raise RuntimeError('Unexpected Apple firmware component type')
        personality = load_plist_xml(xml.rstrip(b'\0'))['C1FD1,0']
        firmware = plist_to_bin_trackpad(personality)
        sha = hashlib.sha256(firmware).hexdigest()
        if sha != FIRMWARE_SHA256:
            raise RuntimeError('Generated J413 firmware differs from the validated 13.5 cohort')
        (out / 'tpmtfw-j413.bin').write_bytes(firmware)
        provenance = {
            'installer_revision': INSTALLER, 'installer_sources_sha256': sources,
            'ipsw': IPSW, 'component': entry['Info']['Path'],
            'component_sha256': hashlib.sha256(component).hexdigest(),
            'apple_manifest_digest': expected.hex(), 'apple_manifest_digest_algorithm': algorithm,
            'generated_firmware_bytes': len(firmware), 'generated_firmware_sha256': sha,
            'source_personality': 'C1FD1,0', 'private_local_firmware': True,
        }
        (out / 'manifest.json').write_text(json.dumps(provenance, indent=2) + '\n')
        print(f'J413 firmware: {len(firmware)} bytes, SHA-256 {sha}')
    finally:
        cache.close_connection()


if __name__ == '__main__':
    main()
