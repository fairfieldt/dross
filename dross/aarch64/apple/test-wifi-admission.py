#!/usr/bin/env python3
"""Host-only negative gates using the retained actual ticket42 capture."""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import unittest
from unittest.mock import patch
import zlib

spec = importlib.util.spec_from_file_location('wifi_admission', Path(__file__).with_name('wifi-admission.py'))
A = importlib.util.module_from_spec(spec)
spec.loader.exec_module(A)


def tuple_bytes(board=b'M=TPHN m=4.7 V=u', chip=b's=C2'):
    body = struct.pack('<I', 8) + chip + b'\0' + board + b'\0'
    return (bytes((0x15, len(body))) + body).ljust(736, b'\0')


class Admission(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = ARGS.evidence
        cls.native = json.loads((cls.base / 'wifi-otp/native-3/acceptance.json').read_text())
        cls.frame = (cls.base / 'wifi-otp/native-3/snapshot/stdout.bin').read_bytes()
        cls.manifest = json.loads((cls.base / 'wifi-firmware-source/extract-2/manifest.json').read_text())
        cls.boot = cls.base / 'wifi-otp/boot-data-1'
        cls.identity = {'silicon': 'C2', 'module': 'TPHN', 'vendor': 'u', 'version': '4.7'}

    def check_capture(self, frame=None, native=None):
        return A.capture(self.frame if frame is None else frame,
                         self.native if native is None else native, ARGS.topology_check)

    def changed(self, offset, fmt, value):
        frame = bytearray(self.frame)
        struct.pack_into(fmt, frame, offset, value)
        struct.pack_into('<I', frame, len(frame) - 4, zlib.crc32(frame[:-4]))
        native = copy.deepcopy(self.native)
        native['snapshot']['sha256'] = A.sha(frame)
        return frame, native

    def test_actual_capture_identity_and_full_gci_aperture(self):
        topology, identity, receipt = self.check_capture()
        self.assertEqual(identity, self.identity)
        self.assertEqual((topology['words'], topology['component_count']), (190, 31))
        gci, = [c for c in topology['components'] if (c['manufacturer'], c['id']) == (0x4bf, 0x840)]
        self.assertEqual((gci['index'], gci['revision']), (84, 19))
        self.assertEqual(gci['regions'], [{'base': 0x18010000, 'bytes': 8192, 'port': 0,
                                          'kind': 'Slave', 'size_kind': 'Inline8K'}])
        self.assertEqual((topology['otp_page'], topology['otp_offset'], topology['otp_halfwords']),
                         (0x18011000, 0x13c, 368))
        self.assertEqual(receipt['otp_sha256'], 'ce35a7c3c205f301cc11d4280774f12378734f63c309109144b3a3eddb572d85')

    def test_every_truncated_frame_rejected(self):
        for end in range(len(self.frame)):
            with self.assertRaises(ValueError, msg=f'prefix{end}'):
                self.check_capture(self.frame[:end])

    def test_bad_crc_flags_fault_and_deadline_rejected(self):
        bad = bytearray(self.frame)
        bad[-1] ^= 1
        with self.assertRaises(ValueError):
            self.check_capture(bad)
        for offset, fmt, value in [(12, '<I', 15), (16, '<H', 17), (18, '<H', 4),
                                   (64, '<Q', 1), (80, '<I', 0xffffffff), (76, '<I', 0x18011000)]:
            frame, native = self.changed(offset, fmt, value)
            with self.assertRaises(ValueError):
                self.check_capture(frame, native)

    def test_native_provenance_is_required_separately(self):
        for key in ('released', 'actual', 'source_after'):
            native = copy.deepcopy(self.native)
            native[key] = False if key == 'released' else {}
            with self.assertRaises(ValueError):
                self.check_capture(native=native)
        native = copy.deepcopy(self.native)
        native['source_after']['carrier_owned'] = ['changed.rs']
        with self.assertRaises(ValueError):
            self.check_capture(native=native)
        native = copy.deepcopy(self.native)
        native['snapshot']['sha256'] = '0' * 64
        with self.assertRaises(ValueError):
            self.check_capture(native=native)

    def test_group_change_and_bme_are_rejected(self):
        frame, native = self.changed(96 + 17 * 4, '<I', 6)
        with self.assertRaises(ValueError):
            self.check_capture(frame, native)
        frame = bytearray(self.frame)
        for at in (96, len(frame) - 456):
            struct.pack_into('<I', frame, at + 17 * 4, 6)
        struct.pack_into('<I', frame, len(frame) - 4, zlib.crc32(frame[:-4]))
        native = copy.deepcopy(self.native)
        native['snapshot']['sha256'] = A.sha(frame)
        with self.assertRaises(ValueError):
            self.check_capture(frame, native)

    def test_metadata_gci_ambiguity_and_short_aperture_fail_in_production_parser(self):
        start = 96 + 452
        # Replace an existing second core identity with GCI, preserving valid
        # table structure: full scan succeeds but uniqueness must reject it.
        for index, value in ((87, 0x4bf84001), (86, 0x18010005)):
            frame, native = self.changed(start + index * 4, '<I', value)
            with self.assertRaises(ValueError):
                self.check_capture(frame, native)

    def test_otp_tuple_cardinality_paths_and_silicon(self):
        self.assertEqual(A.parse_otp(tuple_bytes()), self.identity)
        for board, chip in [(b'M=TPHN m=4.7 V=u M=OTHER', b's=C2'),
                            (b'M=../../x m=4.7 V=u', b's=C2'),
                            (b'M=TPHN V=u', b's=C2'), (b'M=TPHN m=4.7 V=u', b's=C1')]:
            with self.assertRaises(ValueError):
                A.parse_otp(tuple_bytes(board, chip))
        for end in (0, 1, 735):
            with self.assertRaises(ValueError):
                A.parse_otp(tuple_bytes()[:end])
        first = tuple_bytes().rstrip(b'\0') + b'\0'
        with self.assertRaises(ValueError):
            A.parse_otp((first + first).ljust(736, b'\0'))

    def test_boot_uses_actual_antenna_and_keeps_private_values_out_of_receipt(self):
        antenna, evidence, _ = A.boot_inputs(self.boot)
        self.assertEqual(antenna, 'X0')
        self.assertEqual(evidence['calibration']['bytes'], 2216)
        self.assertEqual(evidence['mac']['bytes'], 6)
        self.assertEqual(set(evidence['mac']), {'path', 'bytes', 'sha256'})
        text = json.dumps(evidence)
        mac = (self.boot / 'mac-address-wifi0.bin').read_bytes()
        self.assertNotIn(':'.join(f'{b:02x}' for b in mac), text)

    def test_missing_or_placeholder_antenna_bad_mac_and_absent_calibration_rejected(self):
        real_read = A.read
        real_json = A.json_input
        cases = [('antenna', bytes(8) + b'XX\0' + bytes(5)),
                 ('antenna', bytes(16)), ('antenna', bytes(8) + b'X0abcdef'),
                 ('mac', bytes(6)), ('mac', bytes.fromhex('010203040506')),
                 ('mac', bytes.fromhex('00904cc51238')), ('calibration', b'')]
        fields = {'antenna': '/arm-io/wlan:wifi-antenna-sku-info',
                  'mac': '/chosen:mac-address-wifi0', 'calibration': '/arm-io/wlan:wifi-calibration-msf'}
        for name, replacement in cases:
            manifest, record = real_json(self.boot / 'manifest.json')
            entry = manifest['fields'][fields[name]]
            target = self.boot / entry['file']
            entry.update(bytes=len(replacement), sha256=A.sha(replacement))
            with patch.object(A, 'json_input', return_value=(manifest, record)), \
                 patch.object(A, 'read', side_effect=lambda p, limit: replacement if p == target else real_read(p, limit)):
                with self.assertRaises(ValueError):
                    A.boot_inputs(self.boot)

    def cover(self, manifest=None, identity=None, antenna='X0'):
        return A.coverage(self.manifest if manifest is None else manifest, ARGS.candidates,
                          self.identity if identity is None else identity, antenna)

    def test_exact_variant_content_coverage_and_source_specificity_order(self):
        assets = self.cover()
        self.assertEqual(set(assets), {'bin', 'txt', 'clm_blob', 'txcap_blob'})
        for suffix, asset in assets.items():
            self.assertEqual(asset['resolved_index'], 5)
            self.assertIn('hokkaido-X0', asset['exact_raw_input']['source'])
            names = asset['ordered_filename_candidates']
            self.assertEqual(len(names), 7)
            self.assertTrue(names[0].endswith('apple,hokkaido-TPHN-u-4.7-X0.' + suffix))
        self.assertEqual(assets['txt']['exact_raw_input']['bytes'], 13380)
        self.assertEqual(assets['txt']['resolved_file']['bytes'], 13379)
        self.assertNotEqual(assets['txt']['exact_raw_input']['sha256'],
                            assets['txt']['resolved_file']['sha256'])

    def test_existing_generic_candidate_is_insufficient_without_exact_raw_input(self):
        manifest = copy.deepcopy(self.manifest)
        manifest['inventory'] = [x for x in manifest['inventory'] if 'X0_M-TPHN_V-u__m-4.7.txt' not in x['source']]
        with self.assertRaises(ValueError):
            self.cover(manifest)
        for field, value in [('module', 'OTHER'), ('version', '9.9'), ('vendor', 'z')]:
            identity = {**self.identity, field: value}
            with self.assertRaises(ValueError):
                self.cover(identity=identity)
        with self.assertRaises(ValueError):
            self.cover(antenna='X9')

    def test_bad_exact_raw_representative_candidate_and_source_receipts_rejected(self):
        for mode in ('exact', 'representative', 'candidate', 'duplicate', 'source', 'producer', 'digest'):
            manifest = copy.deepcopy(self.manifest)
            if mode in ('exact', 'representative'):
                name = ('C-4387__s-C2/P-hokkaido-X0_M-TPHN_V-u__m-4.7.txt' if mode == 'exact'
                        else 'C-4387__s-C2/P-hokkaido_M-TPHN_V-u__m-2.1.txt')
                next(x for x in manifest['inventory'] if x['source'] == name)['sha256'] = '0' * 64
            elif mode == 'candidate':
                next(x for x in manifest['candidates'] if x['candidate'].endswith('apple,hokkaido.txt'))['sha256'] = '0' * 64
            elif mode == 'duplicate':
                manifest['inventory'].append(manifest['inventory'][0])
            elif mode == 'source':
                manifest['sources']['asahi_firmware/wifi.py']['sha256'] = '0' * 64
            elif mode == 'producer':
                manifest['script_sha256'] = '0' * 64
            else:
                manifest['image']['sha384'] = '0' * 96
            with self.assertRaises(ValueError):
                self.cover(manifest)

    def test_helper_refuses_trailing_all_ones_missing_terminal_and_oversized_words(self):
        start = 96 + 452
        erom = self.frame[start:start + 190 * 4]
        for invalid in (erom[:-4], erom + struct.pack('<I', 0xffffffff), bytes(4100), b'\x01'):
            result = subprocess.run([str(ARGS.topology_check)], input=invalid, capture_output=True, timeout=5)
            self.assertNotEqual(result.returncode, 0)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--candidates', type=Path, required=True)
    parser.add_argument('--topology-check', type=Path, required=True)
    ARGS = parser.parse_args()
    unittest.main(argv=[__file__], verbosity=2)
