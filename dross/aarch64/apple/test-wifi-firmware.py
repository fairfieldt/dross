#!/usr/bin/env python3
"""CPU-only gates for bounded Apple range extraction and owned-image cleanup."""
import hashlib
import importlib.util
import io
from pathlib import Path
import struct
import unittest
from unittest import mock
import zipfile
import zlib

spec = importlib.util.spec_from_file_location('wifi_firmware', Path(__file__).with_name('wifi-firmware.py'))
fw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fw)


class FirmwareTests(unittest.TestCase):
    def test_pinned_source_response_is_capped_before_hash_or_write(self):
        name = next(iter(fw.SOURCES))
        size = fw.SOURCE_BYTES[name]

        class Response(io.BytesIO):
            def __init__(self, data):
                super().__init__(data)
                self.requests = []

            def read(self, count=-1):
                self.requests.append(count)
                return super().read(count)

        response = Response(b'X' * (size + 1))
        vendor = fw.TASK / 'unused-local-test-vendor'
        self.assertFalse(vendor.exists())
        with mock.patch.object(fw.urllib.request, 'urlopen', return_value=response), \
                mock.patch.object(fw.hashlib, 'sha256', side_effect=AssertionError('oversized input reached hashing')):
            with self.assertRaisesRegex(RuntimeError, 'source length changed'):
                fw.fetch_sources(vendor)
        self.assertEqual(response.requests, [size + 1])
        self.assertTrue(response.closed)
        self.assertFalse(vendor.exists())
        self.assertEqual(set(fw.SOURCES), set(fw.SOURCE_BYTES))
        self.assertEqual(fw.read_source(io.BytesIO(b'abc'), 3), b'abc')
        with self.assertRaisesRegex(RuntimeError, 'source length changed'):
            fw.read_source(io.BytesIO(b'ab'), 3)

    def test_metadata_size_and_eof_reads_are_bounded_before_backend(self):
        class Recording(io.BytesIO):
            def __init__(self, data):
                super().__init__(data)
                self.requests = []

            def read(self, size=-1):
                self.requests.append(size)
                return super().read(size)

        class Reader(fw.MetadataReadLimit, Recording):
            ARCHIVE_BYTES = 64
            MAX_READ = 16
            MAX_TOTAL = 24

        reader = Reader(b'X' * 64)
        for size in [-1, None, 17]:
            with self.assertRaisesRegex(RuntimeError, 'metadata read exceeds'):
                reader.read(size)
        self.assertEqual(reader.requests, [])
        reader.seek(60)
        self.assertEqual(reader.read(), b'XXXX')
        self.assertEqual(reader.requests, [4])
        with self.assertRaisesRegex(RuntimeError, 'metadata read exceeds'):
            reader.read(1)

    def test_metadata_cumulative_read_and_download_budgets_do_not_reset_on_seek(self):
        class Reader(fw.MetadataReadLimit, io.BytesIO):
            ARCHIVE_BYTES = 64
            MAX_READ = 16
            MAX_TOTAL = 24

        reader = Reader(b'X' * 64)
        for _ in range(3):
            reader.seek(0)
            self.assertEqual(len(reader.read(8)), 8)
        with self.assertRaisesRegex(RuntimeError, 'cumulative read budget'):
            reader.read(1)
        self.assertEqual(reader.metadata_read_bytes, 24)
        reader.admit_partial(0, 16)
        reader.admit_partial(16, 8)
        with self.assertRaisesRegex(RuntimeError, 'cumulative download budget'):
            reader.admit_partial(24, 1)
        for offset, size in [(-1, 1), (64, 1), (65, 0), (0, 17), (0, -1)]:
            with self.assertRaisesRegex(RuntimeError, 'metadata read exceeds'):
                reader.admit_partial(offset, size)
        self.assertEqual(reader.metadata_fetched_bytes, 24)

    def test_actual_zip_parser_central_directory_cannot_accumulate_past_read_cap(self):
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, 'w') as writer:
            for index in range(100):
                writer.writestr(f'entry-{index:03}', b'x')
        body = archive.getvalue()

        class Recording(io.BytesIO):
            def __init__(self, data):
                super().__init__(data)
                self.requests = []

            def read(self, size=-1):
                self.requests.append(size)
                return super().read(size)

        class Reader(fw.MetadataReadLimit, Recording):
            ARCHIVE_BYTES = len(body)
            MAX_READ = 1024
            MAX_TOTAL = len(body) * 3

        limited = Reader(body)
        with self.assertRaisesRegex(RuntimeError, 'metadata read exceeds'):
            zipfile.ZipFile(limited)
        self.assertTrue(limited.requests)
        self.assertLessEqual(max(limited.requests), Reader.MAX_READ)
        # Same real ZIP parser without the cap proves this is the central
        # directory read, rather than a fixture rejected before parsing it.
        original = Recording(body)
        with zipfile.ZipFile(original) as unbounded:
            self.assertEqual(len(unbounded.infolist()), 100)
        self.assertGreater(max(original.requests), Reader.MAX_READ)

    def test_exact_content_range_admission(self):
        self.assertTrue(fw.range_header('bytes 30-99/1000', 30, 70, 1000))
        for header in ['bytes 0-99/1000', 'bytes 30-100/1000', 'bytes 30-99/999', None, '']:
            self.assertFalse(fw.range_header(header, 30, 70, 1000))

    def test_streamed_deflate_checks_all_lengths_crc_digest_and_bounded_writes(self):
        data = b'0123456789abcdef' * (fw.CHUNK // 4) + b'last'
        compressor = zlib.compressobj(wbits=-15)
        compressed = compressor.compress(data) + compressor.flush()
        crc, digest = zlib.crc32(data), hashlib.sha384(data).hexdigest()

        class Bounded(io.BytesIO):
            def write(self, piece):
                if len(piece) > fw.CHUNK:
                    raise AssertionError('unbounded output allocation')
                return super().write(piece)

        destination = Bounded()
        proof = fw.inflate(io.BytesIO(compressed), destination, len(compressed), len(data), crc, digest)
        self.assertEqual(destination.getvalue(), data)
        self.assertEqual(proof['bytes'], len(data))
        cases = [(compressed[:-1], len(compressed), len(data), crc, digest),
                 (compressed + b'extra', len(compressed) + 5, len(data), crc, digest),
                 (compressed, len(compressed), len(data) - 1, crc, digest),
                 (compressed, len(compressed), len(data) + 1, crc, digest),
                 (compressed, len(compressed), len(data), crc ^ 1, digest),
                 (compressed, len(compressed), len(data), crc, '0' * 96)]
        for body, count, size, check, hash_value in cases:
            with self.assertRaises(RuntimeError):
                fw.inflate(io.BytesIO(body), Bounded(), count, size, check, hash_value)

    def test_actual_zip_local_header_must_match_central_identity_and_method(self):
        source = io.BytesIO()
        with zipfile.ZipFile(source, 'w', compression=zipfile.ZIP_DEFLATED) as archive:
            archive.writestr(fw.MEMBER, b'firmware fixture' * 99)
        body = source.getvalue()
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            entry = archive.getinfo(fw.MEMBER)
        self.assertEqual(fw.member_offset(io.BytesIO(body), entry), 30 + len(fw.MEMBER))
        for at, value in [(0, 0), (6, 1), (8, 0), (30, ord('X'))]:
            modified = bytearray(body)
            if at in (6, 8):
                struct.pack_into('<H', modified, at, value)
            else:
                modified[at] = value
            with self.assertRaises(RuntimeError):
                fw.member_offset(io.BytesIO(modified), entry)

    def test_every_j413_identity_must_match_pinned_apple_digest_and_member(self):
        def identity(name, digest):
            return {'Info': {'DeviceClass': 'j413ap'}, 'Manifest': {'BaseSystem': {
                'Info': {'Path': name}, 'Digest': bytes.fromhex(digest)}}}
        good = identity(fw.MEMBER, fw.APPLE_SHA384)
        self.assertEqual(fw.j413_entry({'BuildIdentities': [good, good]}), good['Manifest']['BaseSystem'])
        for identities in [[], [good, identity('other.dmg', fw.APPLE_SHA384)],
                           [good, identity(fw.MEMBER, '0' * 96)]]:
            with self.assertRaises(RuntimeError):
                fw.j413_entry({'BuildIdentities': identities})

    def test_zip64_local_placeholders_use_exact_complete_extra_sizes(self):
        source = io.BytesIO()
        with zipfile.ZipFile(source, 'w', compression=zipfile.ZIP_DEFLATED) as archive:
            with archive.open(fw.MEMBER, 'w', force_zip64=True) as file:
                file.write(b'ZIP64 fixture' * 99)
        body = source.getvalue()
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            entry = archive.getinfo(fw.MEMBER)
        self.assertEqual(fw.member_offset(io.BytesIO(body), entry), 30 + len(fw.MEMBER) + 20)
        extra = struct.pack('<HHQQ', 1, 16, 1815115416, 651410105)
        self.assertEqual(fw.local_sizes(extra, 0xffffffff, 0xffffffff), (1815115416, 651410105))
        for bad in [b'', extra[:3], extra[:-1], extra + extra, struct.pack('<HHQ', 1, 8, 1815115416)]:
            with self.assertRaises(RuntimeError):
                fw.local_sizes(bad, 0xffffffff, 0xffffffff)

    def test_candidate_paths_and_image_detach_are_confined_to_owned_inputs(self):
        self.assertTrue(fw.safe_candidate('brcm/brcmfmac4387c2-pcie.apple,fixture.bin'))
        for name in ['/brcm/brcmfmac4387.bin', '../brcm/brcmfmac4387.bin',
                     'brcm/../brcmfmac4387.bin', 'other/brcmfmac4387.bin', 'brcm/brcmfmac4388.bin', '']:
            self.assertFalse(fw.safe_candidate(name))
        image = fw.TASK / 'fixture/BaseSystem.dmg'
        owned = {'image-path': str(image), 'system-entities': [{'dev-entry': '/dev/disk999'}]}
        other = {'image-path': '/unrelated/user.dmg', 'system-entities': [{'dev-entry': '/dev/disk1'}]}
        self.assertEqual(fw.mounted_image({'images': [other, owned]}, image), [owned])
        self.assertEqual(fw.mounted_image({'images': [other]}, image), [])


if __name__ == '__main__':
    unittest.main()
