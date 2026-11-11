#!/usr/bin/env python3
"""Inventory unselected BCM4387 firmware candidates from Apple's J413 recovery image."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import time
import urllib.request
import zipfile
import zlib

REPO = Path(__file__).resolve().parents[3]
TASK = REPO / 'target/apple-m2/wifi-firmware'
INSTALLER = 'e93743d52178b3e26e428fa05174ef549abf30cb'
IPSW = 'https://updates.cdn-apple.com/2023SummerFCS/fullrestores/032-69606/D3E05CDF-E105-434C-A4A1-4E3DC7668DD0/UniversalMac_13.5_22G74_Restore.ipsw'
IPSW_BYTES = 12893195726
MANIFEST_SHA256 = '09e3d094f126bbc8d530aa230159b8d3077f3e193520a8e2b3b273e799d63834'
MEMBER = '022-15462-082.dmg'
DMG_BYTES = 1815115416
COMPRESSED_BYTES = 651410105
APPLE_SHA384 = '3ffa1cb7054148aaa9770f2a45aa4fde5500d49c6f6949d997efac6572eb5af0d859c5a40c0ab36742790215734ddaf7'
CHUNK = 1 << 20
MAX_METADATA_READ = 64 << 20
MAX_METADATA_TOTAL = 128 << 20
SOURCES = {
    'src/util.py': '38ed1430a14497c6e8731a1beb470bdf53f45bb4f35bb34e02ddc5cecb2a23aa',
    'src/urlcache.py': '5088ca127bb97b5dcab3e0990f6ec0ef973b4529cc262f1c29c20d19a663ef72',
    'src/stub.py': 'b4a0dd897ec9c3dc2d9d47b661a2c41ecd58adf0b33e2ad43cec6c2266a1ff8c',
    'LICENSE': '811207d92b81da5b5e97cdfa52542769d8783325da5b422262ccecfa2d23c5a9',
    'asahi_firmware/wifi.py': 'd687bae98ad8aca35a607c04578ca1d64a3b35f9f9527abfe716cad186342b9f',
    'asahi_firmware/core.py': '1f1527b3a0178ea1fbf633f1aced57d78557ffb326d99f1001b5ad880a29393e',
    'asahi_firmware/cpio.py': 'cdf0058de83f2de8e9e65e5ecb6946f0ce5d57dd5e05839bf5375509964b634a',
}
SOURCE_BYTES = {
    'src/util.py': 11639, 'src/urlcache.py': 7299, 'src/stub.py': 20792,
    'LICENSE': 1072, 'asahi_firmware/wifi.py': 5463,
    'asahi_firmware/core.py': 2753, 'asahi_firmware/cpio.py': 2423,
}


class MetadataReadLimit:
    """Reject oversized ZIP metadata before URLCache accumulates its blocks."""
    ARCHIVE_BYTES = IPSW_BYTES
    MAX_READ = MAX_METADATA_READ
    MAX_TOTAL = MAX_METADATA_TOTAL

    def __init__(self, *args, **kwargs):
        self.metadata_read_bytes = 0
        self.metadata_fetched_bytes = 0
        super().__init__(*args, **kwargs)

    def read(self, size=-1):
        offset = self.tell()
        # Older zipfile versions read the short EOF tail without a size. Turn
        # that into a finite request; an archive-sized read still fails here.
        if size is None or size < 0:
            size = self.ARCHIVE_BYTES - offset
        self._range(offset, size)
        if size > self.MAX_TOTAL - self.metadata_read_bytes:
            raise RuntimeError('ZIP metadata cumulative read budget exceeded')
        self.metadata_read_bytes += size
        return super().read(size)

    def _range(self, offset, size):
        if (offset < 0 or size < 0 or size > self.MAX_READ
                or offset > self.ARCHIVE_BYTES or size > self.ARCHIVE_BYTES - offset):
            raise RuntimeError('ZIP metadata read exceeds its admitted range or size')

    def admit_partial(self, offset, size):
        self._range(offset, size)
        if size > self.MAX_TOTAL - self.metadata_fetched_bytes:
            raise RuntimeError('ZIP metadata cumulative download budget exceeded')
        self.metadata_fetched_bytes += size


def read_source(response, expected_size):
    data = response.read(expected_size + 1)
    if len(data) != expected_size:
        raise RuntimeError('Pinned installer source length changed')
    return data


def sha(path):
    value = hashlib.sha256()
    with path.open('rb') as file:
        for piece in iter(lambda: file.read(CHUNK), b''):
            value.update(piece)
    return value.hexdigest()


def range_header(value, offset, size, total):
    return value == f'bytes {offset}-{offset + size - 1}/{total}'


def open_range(offset, size):
    request = urllib.request.Request(IPSW, headers={
        'Range': f'bytes={offset}-{offset + size - 1}', 'Accept-Encoding': 'identity'})
    response = urllib.request.urlopen(request, timeout=60)
    if (response.status != 206
            or not range_header(response.headers.get('Content-Range'), offset, size, IPSW_BYTES)
            or int(response.headers.get('Content-Length', '-1')) != size):
        response.close()
        raise RuntimeError('Apple server did not return the exact requested byte range')
    return response


def inflate(source, destination, compressed, expected_size, expected_crc, expected_sha384):
    """Bound memory/output while checking ZIP CRC, exact lengths and Apple digest."""
    decoder = zlib.decompressobj(-15)
    digest = hashlib.sha384()
    compressed_digest = hashlib.sha256()
    written = crc = 0
    remaining = compressed
    next_progress = 64 << 20
    while remaining:
        piece = source.read(min(CHUNK, remaining))
        if not piece or len(piece) > remaining:
            raise RuntimeError('Truncated compressed ZIP member')
        remaining -= len(piece)
        compressed_digest.update(piece)
        while piece:
            output = decoder.decompress(piece, CHUNK)
            following = decoder.unconsumed_tail
            if len(output) + written > expected_size:
                raise RuntimeError('ZIP member exceeds its admitted uncompressed size')
            destination.write(output)
            digest.update(output)
            crc = zlib.crc32(output, crc)
            written += len(output)
            if following == piece and not output:
                raise RuntimeError('Stalled ZIP decoder')
            piece = following
        if written >= next_progress:
            print(f'BaseSystem extracted {written}/{expected_size} bytes', flush=True)
            next_progress = written + (64 << 20)
    if (not decoder.eof or decoder.unused_data or source.read(1)
            or written != expected_size or crc != expected_crc
            or digest.hexdigest() != expected_sha384):
        raise RuntimeError('ZIP length/CRC or Apple BaseSystem digest mismatch')
    return {'bytes': written, 'sha384': digest.hexdigest(), 'zip_crc32': crc,
            'compressed_sha256': compressed_digest.hexdigest()}


def j413_entry(manifest):
    entries = [identity['Manifest']['BaseSystem']
               for identity in manifest['BuildIdentities']
               if identity['Info']['DeviceClass'] == 'j413ap']
    if not entries or any(entry['Info']['Path'] != MEMBER
                          or entry['Digest'].hex() != APPLE_SHA384 for entry in entries):
        raise RuntimeError('Missing or inconsistent pinned J413 BaseSystem identity')
    return entries[0]


def local_sizes(extra, size, compressed):
    """Resolve ZIP64 local placeholders in size,compressed order (ZIP field1)."""
    found = None
    while extra:
        if len(extra) < 4:
            raise RuntimeError('Truncated ZIP extra field header')
        kind, count = struct.unpack('<HH', extra[:4])
        if len(extra) < 4 + count:
            raise RuntimeError('Truncated ZIP extra field')
        if kind == 1:
            if found is not None:
                raise RuntimeError('Ambiguous duplicate ZIP64 extra field')
            found = extra[4:4 + count]
        extra = extra[4 + count:]
    values = [size, compressed]
    for index, value in enumerate(values):
        if value == 0xffffffff:
            if found is None or len(found) < 8:
                raise RuntimeError('Missing ZIP64 local size')
            values[index], = struct.unpack('<Q', found[:8])
            found = found[8:]
    return tuple(values)


def member_offset(cache, entry):
    cache.seek(entry.header_offset)
    header = cache.read(30)
    signature, version, flags, method, mtime, mdate, crc, compressed, size, names, extra = struct.unpack('<IHHHHHIIIHH', header)
    if signature != 0x04034b50 or flags & 1 or method != zipfile.ZIP_DEFLATED:
        raise RuntimeError('Unsupported ZIP local header')
    if cache.read(names).decode('utf-8') != MEMBER:
        raise RuntimeError('ZIP local filename differs from central directory')
    extra_bytes = cache.read(extra) if extra else b''
    size, compressed = local_sizes(extra_bytes, size, compressed)
    if not flags & 8 and (crc, compressed, size) != (entry.CRC, entry.compress_size, entry.file_size):
        raise RuntimeError('ZIP local sizes/CRC differ from central directory')
    return entry.header_offset + 30 + names + extra


def fetch_sources(vendor):
    records = {}
    for name, expected in SOURCES.items():
        url = f'https://raw.githubusercontent.com/AsahiLinux/asahi-installer/{INSTALLER}/{name}'
        with urllib.request.urlopen(url, timeout=30) as response:
            data = read_source(response, SOURCE_BYTES[name])
        if hashlib.sha256(data).hexdigest() != expected:
            raise RuntimeError(f'Pinned installer source changed: {name}')
        path = vendor / name.removeprefix('src/')
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        records[name] = {'url': url, 'sha256': expected, 'bytes': len(data)}
    (vendor / 'asahi_firmware/__init__.py').write_text('')
    return records


def mounted_image(info, image):
    return [item for item in info.get('images', [])
            if Path(item.get('image-path', '')).resolve() == image.resolve()]


def image_info(out, label, image):
    command = ['hdiutil', 'info', '-plist']
    result = subprocess.run(command, capture_output=True)
    (out / (label + '.stderr')).write_bytes(result.stderr)
    if result.returncode:
        raise RuntimeError('Cannot establish disk-image attachment state')
    info = plistlib.loads(result.stdout)
    # Retain only this task's image entries, not unrelated user image paths.
    (out / (label + '.plist')).write_bytes(plistlib.dumps({'images': mounted_image(info, image)}))
    return info


def detach(image, out):
    matches = mounted_image(image_info(out, 'before-detach', image), image)
    commands = []
    for item in matches:
        entries = [entry['dev-entry'] for entry in item.get('system-entities', []) if 'dev-entry' in entry]
        if not entries:
            raise RuntimeError('Owned image is attached but has no detachable device entry')
        # Entries come only from the exact owned image's hdiutil record.
        command = ['hdiutil', 'detach', entries[0]]
        result = subprocess.run(command, capture_output=True)
        commands.append({'command': command, 'status': result.returncode,
                         'stdout': result.stdout.decode(errors='replace'),
                         'stderr': result.stderr.decode(errors='replace')})
    (out / 'detach.json').write_text(json.dumps(commands, indent=2) + '\n')
    if mounted_image(image_info(out, 'after-detach', image), image):
        raise RuntimeError('Owned image remains attached; preserve backing file')


def safe_candidate(name):
    path = PurePosixPath(name)
    return (not path.is_absolute() and '..' not in path.parts
            and path.parts[0:1] == ('brcm',) and path.name.startswith('brcmfmac4387'))


def collect(wifi, candidates):
    from asahi_firmware.wifi import WiFiFWCollection
    inventory = []
    for path in sorted(wifi.rglob('*')):
        relative = path.relative_to(wifi)
        if path.is_file() and any(re.fullmatch(r'C-4387(?:__.*)?', part) for part in relative.parts):
            if not path.resolve().is_relative_to(wifi.resolve()):
                raise RuntimeError('Firmware link escapes the read-only Wi-Fi source')
            inventory.append({'source': str(relative), 'bytes': path.stat().st_size, 'sha256': sha(path)})
    if not inventory:
        raise RuntimeError('No BCM4387 firmware in pinned recovery image')
    collection = WiFiFWCollection(str(wifi))
    result = []
    for name, firmware in sorted(collection.files()):
        if not name.startswith('brcm/brcmfmac4387'):
            continue
        if not safe_candidate(name):
            raise RuntimeError('Unexpected candidate output path')
        path = candidates / name
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        with path.open('xb') as output:
            os.chmod(path, 0o600)
            output.write(firmware.data)
        result.append({'candidate': name, 'source': firmware.name,
                       'bytes': len(firmware.data), 'sha256': sha(path)})
    if not result:
        raise RuntimeError('Pinned preprocessing produced no BCM4387 candidates')
    return inventory, result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    if sys.platform != 'darwin':
        parser.error('This host step uses macOS read-only hdiutil; no administrator access is requested.')
    if work.exists() or not work.is_relative_to(TASK) or work == TASK:
        parser.error('--work must be a new directory below this checkout target/apple-m2/wifi-firmware/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a new persistent results directory')
    if shutil.disk_usage(REPO).free < DMG_BYTES * 2 + (128 << 20):
        parser.error('Need at least 4 GiB free for bounded recovery extraction')
    work.mkdir(parents=True, mode=0o700)
    out.mkdir(parents=True)
    vendor, image, mount, candidates = work / 'installer', work / 'BaseSystem.dmg', work / 'mount', work / 'candidates'
    receipt = {'scope': 'Host-only candidate inventory/preprocessing. No hallow access, final module/antenna selection, firmware load or RF.',
               'script_sha256': sha(Path(__file__)), 'installer_pin': INSTALLER, 'ipsw': IPSW,
               'started_ns': time.time_ns(), 'selected_firmware': None, 'candidate_only': True}
    attached = False
    safe_to_remove = True
    cache = None
    error = None
    try:
        receipt['sources'] = fetch_sources(vendor)
        sys.dont_write_bytecode = True
        sys.path.insert(0, str(vendor))
        from urlcache import URLCache

        class StrictCache(MetadataReadLimit, URLCache):
            MAX_READAHEAD = MIN_READAHEAD = 1

            def get_size(self):
                request = urllib.request.Request(IPSW, method='HEAD')
                with urllib.request.urlopen(request, timeout=30) as response:
                    if response.status != 200 or int(response.headers.get('Content-Length', '-1')) != IPSW_BYTES:
                        raise RuntimeError('Pinned IPSW size changed')
                return IPSW_BYTES

            def get_partial(self, offset, size, bypass_cache=False):
                self.admit_partial(offset, size)
                with open_range(offset, size) as response:
                    data = response.read(size + 1)
                if len(data) != size:
                    raise RuntimeError('Incorrect ranged metadata response length')
                return data

        cache = StrictCache(IPSW)
        with zipfile.ZipFile(cache) as archive:
            entry = archive.getinfo(MEMBER)
            if (entry.file_size, entry.compress_size, entry.compress_type) != (DMG_BYTES, COMPRESSED_BYTES, zipfile.ZIP_DEFLATED):
                raise RuntimeError('Pinned BaseSystem ZIP entry changed')
            info = archive.getinfo('BuildManifest.plist')
            if info.file_size > 64 << 20 or info.compress_size > 32 << 20:
                raise RuntimeError('Unexpected manifest size')
            data = archive.read(info)
            if hashlib.sha256(data).hexdigest() != MANIFEST_SHA256:
                raise RuntimeError('Pinned Apple manifest changed')
            j413_entry(plistlib.loads(data))
            offset = member_offset(cache, entry)
        receipt['metadata'] = {'max_read_bytes': MAX_METADATA_READ,
                               'max_total_bytes': MAX_METADATA_TOTAL,
                               'read_bytes': cache.metadata_read_bytes,
                               'fetched_bytes': cache.metadata_fetched_bytes}
        receipt['zip'] = {'member': MEMBER, 'data_offset': offset, 'compressed_bytes': entry.compress_size,
                          'bytes': entry.file_size, 'crc32': entry.CRC, 'manifest_sha256': MANIFEST_SHA256}
        print(f'Downloading only {entry.compress_size} compressed BaseSystem bytes from the {IPSW_BYTES}-byte IPSW', flush=True)
        with open_range(offset, entry.compress_size) as source, image.open('xb') as output:
            receipt['image'] = inflate(source, output, entry.compress_size, entry.file_size, entry.CRC, APPLE_SHA384)
        os.chmod(image, 0o600)
        mount.mkdir(mode=0o700)
        command = ['hdiutil', 'attach', '-readonly', '-nobrowse', '-noautoopen', '-plist', '-mountpoint', str(mount), str(image)]
        attached = True  # Even a failed attach must be checked before deleting its image.
        safe_to_remove = False
        result = subprocess.run(command, capture_output=True)
        (out / 'attach.plist').write_bytes(result.stdout)
        (out / 'attach.stderr').write_bytes(result.stderr)
        receipt['attach'] = {'command': command, 'status': result.returncode}
        if result.returncode:
            raise RuntimeError('Read-only BaseSystem attachment failed; no privilege or disk changes will be requested')
        entities = plistlib.loads(result.stdout).get('system-entities', [])
        if not any(Path(entity.get('mount-point', '')).resolve() == mount for entity in entities):
            raise RuntimeError('hdiutil did not mount the exact task-owned path')
        wifi = mount / 'usr/share/firmware/wifi'
        if not wifi.is_dir() or not wifi.resolve().is_relative_to(mount):
            raise RuntimeError('Missing read-only recovery Wi-Fi source')
        receipt['inventory'], receipt['candidates'] = collect(wifi, candidates)
        receipt['candidate_directory'] = str(candidates)
        receipt['passed'] = True
        print(f"BCM4387: {len(receipt['inventory'])} source files, {len(receipt['candidates'])} unselected candidates", flush=True)
    except Exception as exception:
        error = exception
        receipt['passed'] = False
        receipt['error'] = f'{type(exception).__name__}: {exception}'
    finally:
        if cache is not None:
            cache.close_connection()
        if attached:
            try:
                detach(image, out)
                safe_to_remove = True
            except Exception as exception:
                receipt['detach_error'] = f'{type(exception).__name__}: {exception}'
                receipt['passed'] = False
                error = error or exception
        if safe_to_remove:
            image.unlink(missing_ok=True)
            if mount.exists():
                mount.rmdir()
        if vendor.exists():
            shutil.rmtree(vendor)
        receipt['cleanup'] = {'image_removed': not image.exists(), 'vendor_removed': not vendor.exists(),
                              'backing_retained_for_attachment': not safe_to_remove,
                              'candidate_consumer': 'Root active firmware admission/actual OTP comparison; candidates remain unselected' if candidates.exists() else None}
        receipt['finished_ns'] = time.time_ns()
        (out / 'manifest.json').write_text(json.dumps(receipt, indent=2) + '\n')
    if error is not None:
        raise SystemExit(receipt.get('error', receipt.get('detach_error')))


if __name__ == '__main__':
    main()
