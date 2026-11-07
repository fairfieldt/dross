#!/usr/bin/env python3
"""Host-only regressions for the crash oracle; no QEMU or devices required."""
import importlib.util
import os
import random
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('crash', HERE / 'crash-test.py')
c = importlib.util.module_from_spec(spec)
spec.loader.exec_module(c)


def tree(seeds=None, logs=None, sectors=None):
    t = c.Tree()
    t.seeds = seeds or {}
    t.logs = logs or {}
    t.sectors = sectors or {}
    return t


def oracle(lines, baseline=None):
    return c.PrefixChecker(baseline or c.Model(), lines)


def payload(seed=3, size=100):
    return struct.pack('<IIQQ', c.MAGIC, 0, seed, size) + c.expected(24, size - 24, seed)


class PrefixTests(unittest.TestCase):
    def test_unbounded_backlog(self):
        p = oracle([(6000, 'CW intent f0 3'), (6001, 'CW ack f0 3')])
        self.assertEqual(p.check(1, [tree({'f0': 3})]), [])
        self.assertEqual(p.last, 1)

    def test_intervening_ack_is_not_discarded(self):
        p = oracle([(6000, 'CW intent f0 3'), (6001, 'CW ack f0 3'),
                    (6002, 'CW intent f1 5')])
        self.assertTrue(p.check(1, [tree({'f1': 5})]))

    def test_intervening_log_and_sector_guarantees(self):
        for event in ('CW logack l0 100', 'CW sector o0 2 5'):
            p = oracle([(6000, event), (6001, 'CW intent f0 3')])
            self.assertTrue(p.check(1, [tree({'f0': 3})]))

    def test_received_ack_cannot_be_ignored(self):
        p = oracle([(1, 'CW intent f0 3'), (2, 'CW ack f0 3')])
        self.assertTrue(p.check(3, [tree()]))

    def test_late_ack_timing_is_an_explicit_expected_limit(self):
        # If this ack really happened before disk record 1, the lost file is a
        # durability bug. Receipt order alone cannot prove that timing.
        p = oracle([(6000, 'CW intent f0 3'), (6001, 'CW ack f0 3')])
        self.assertEqual(p.check(1, [tree()]), [])
        strict = p.models[-1]
        self.assertTrue(strict.problems(tree()))

    def test_deletion_resurrection_and_later_intent(self):
        m = c.Model(); m.allowed['f0'] = {3}
        events = [(1, 'CW intent f0 0'), (2, 'CW ack f0 0')]
        self.assertTrue(oracle(events, m).check(3, [tree({'f0': 3})]))
        self.assertEqual(oracle(events + [(6, 'CW intent f0 3')], m).check(3, [tree({'f0': 3})]), [])

    def test_unknown_file_and_missing_baseline_file(self):
        self.assertTrue(oracle([]).check(1, [tree({'f8': 9})]))
        self.assertTrue(oracle([]).check(1, [tree({'f8': 0})]))
        m = c.Model(); m.allowed['f0'] = {3}
        self.assertTrue(oracle([], m).check(1, [tree()]))

    def test_baseline_log_and_sector_constraints_survive(self):
        m = c.Model(); m.logs['l0'] = 100; m.sectors['o0', 2] = 5
        self.assertTrue(oracle([], m).check(1, [tree(logs={'l0': 100, 'o0': 65536}, sectors={('o0', 2): 4})]))
        self.assertTrue(oracle([], m).check(1, [tree(logs={'l0': 99, 'o0': 65536}, sectors={('o0', 2): 5})]))
        self.assertEqual(oracle([], m).check(1, [tree(logs={'l0': 100, 'o0': 65536}, sectors={('o0', 2): 6})]), [])

    def test_nonmonotone_observations_rejected(self):
        p = oracle([(100, 'CW intent f0 3'), (101, 'CW ack f0 3')])
        self.assertEqual(p.check(1, [tree({'f0': 3})]), [])
        # Force progress past the ack, then rollback cannot select an old cut.
        self.assertEqual(p.check(102, [tree({'f0': 3})]), [])
        self.assertTrue(p.check(103, [tree()]))

    def test_nonmonotone_without_received_ack(self):
        p = oracle([(100, 'CW intent f0 3'), (101, 'CW ack f0 3'), (102, 'CW intent f1 5')])
        self.assertEqual(p.check(1, [tree({'f0': 3, 'f1': 5})]), [])
        self.assertTrue(p.check(2, [tree()]))

    def test_same_record_requires_shared_prefix(self):
        events = [(100, 'CW intent f0 3'), (101, 'CW ack f0 3'), (102, 'CW intent f1 5')]
        self.assertTrue(oracle(events).check(1, [tree(), tree({'f0': 3, 'f1': 5})]))
        self.assertEqual(oracle(events).check(1, [tree(), tree({'f0': 3})]), [])

    def test_malformed_line_rejected(self):
        for line in ('CW ack', 'CW sector o0 1', 'CW mystery x 2', 'CW ack f0 xyz', 'CW logack l0 -1', 'CW have o0 bad 100'):
            with self.assertRaises(ValueError): oracle([(1, line)])

    def test_unordered_transcript_rejected(self):
        with self.assertRaises(ValueError): oracle([(2, 'CW synced'), (1, 'CW done')])

    def test_baseline_and_prior_prefix_are_not_mutated(self):
        m = c.Model(); m.allowed['f0'] = {3}; m.sectors['o0', 1] = 5
        p = oracle([(10, 'CW intent f0 7'), (11, 'CW sector o0 1 6')], m)
        self.assertEqual(m.allowed, {'f0': {3}})
        self.assertEqual(p.models[0].allowed, {'f0': {3}})
        self.assertEqual(p.models[0].sectors, {('o0', 1): 5})


class ContentTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.root = Path(self.temp.name)
    def tearDown(self): self.temp.cleanup()
    def inspect(self): return c.inspect_tree(self.root)[0]

    def test_all_header_file_classes_and_nested_content(self):
        for name in ('f0', 't0', 'b0', 'd0/n0', 'h0', 'x-unlinked'):
            p = self.root / name; p.parent.mkdir(exist_ok=True); p.write_bytes(payload())
        self.assertEqual(self.inspect(), [])
        for p in self.root.rglob('*'):
            if p.is_file():
                original = p.read_bytes(); p.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
                self.assertTrue(self.inspect(), str(p)); p.write_bytes(original)

    def test_f_header_size_and_short_file(self):
        p = self.root / 'f0'
        for data in (b'', b'bad', bytes(100), payload(size=99) + b'x'):
            p.write_bytes(data); self.assertTrue(self.inspect())

    def test_noise_short_and_truncated_are_permitted(self):
        for name in ('t0', 'b0', 'd0/n0'):
            p = self.root / name; p.parent.mkdir(exist_ok=True)
            for data in (b'', b'partial', payload()[:40]):
                p.write_bytes(data); self.assertEqual(self.inspect(), [])

    def test_log_bytes(self):
        p = self.root / 'l0'; p.write_bytes(c.expected(0, 100, 7))
        self.assertEqual(self.inspect(), [])
        p.write_bytes(bytes(100)); self.assertTrue(self.inspect())

    def test_sector_content_position_and_alignment(self):
        p = self.root / 'o0'; record = struct.pack('<QQ', 3, 0) + bytes([39]) * 496
        for data in (bytes(512), record):
            p.write_bytes(data); self.assertEqual(self.inspect(), [])
        for data in (record[:-1], record[:-1] + b'x', bytes(512) + record):
            p.write_bytes(data); self.assertTrue(self.inspect())

    def test_unsupported_entries_and_symlink(self):
        p = self.root / 's0'; p.symlink_to('f1'); self.assertEqual(self.inspect(), [])
        p.unlink(); p.symlink_to('f2'); self.assertTrue(self.inspect()); p.unlink()
        (self.root / 'unknown').write_bytes(payload()); self.assertTrue(self.inspect())
        (self.root / 'unknown').unlink(); os.mkfifo(self.root / 'fifo'); self.assertTrue(self.inspect())

    def test_extraction_failure_is_not_empty_success(self):
        class Reply:
            returncode = 0; stdout = ''; stderr = 'debugfs 1.47.2\nrdump: Input/output error\n'
        with patch.object(c, 'fsck', return_value=None), patch.object(c.subprocess, 'run', return_value=Reply()):
            self.assertTrue(c.inspect_image(self.root / 'image', self.root, allow_missing=True)[0])

    def test_only_explicit_missing_root_is_permitted(self):
        class Reply:
            returncode = 0; stdout = ''; stderr = 'debugfs 1.47.2\n/w: File not found by ext2_lookup \n'
        with patch.object(c, 'fsck', return_value=None), patch.object(c.subprocess, 'run', return_value=Reply()):
            self.assertEqual(c.inspect_image(self.root / 'image', self.root, allow_missing=True)[0], [])
            self.assertTrue(c.inspect_image(self.root / 'image', self.root)[0])

    def test_only_chown_warnings_are_permitted(self):
        class Reply:
            returncode = 0; stdout = ''; stderr = ''
        def extract(*args, **kwargs):
            command = args[0][2]; dump = Path(command.split(' ', 2)[2]); (dump / 'w').mkdir()
            r = Reply(); r.stderr = 'debugfs 1.47.2\ndump_file: Operation not permitted while changing ownership of ' + str(dump / 'w/f0') + '\n'
            return r
        with patch.object(c, 'fsck', return_value=None), patch.object(c.subprocess, 'run', side_effect=extract):
            self.assertEqual(c.inspect_image(self.root / 'image', self.root)[0], [])

    def test_truncated_or_invalid_binary_log_rejected(self):
        p = self.root / 'log'
        for data in (b'x', struct.pack('<BQI', 1, 0, 512) + bytes(10), struct.pack('<BQI', 9, 0, 0)):
            p.write_bytes(data)
            with self.assertRaises(ValueError): list(c.nbddisk.read_log(p))

    def test_failed_sample_retains_full_log_image_and_baseline(self):
        log = self.root / 'run.log'; base = self.root / 'base.img'; base.write_bytes(b'original image')
        writer = c.nbddisk.Log(log); writer.add(c.nbddisk.LOG_LINE, data=b'CW synced'); writer.close()
        model = c.Model(); model.sectors['o0', 1] = 5
        keep = self.root / 'fail-2.img'  # Every failure, not just fail-1.
        reports = []
        def report(what, bad): reports.append((what, bad)); return keep
        for exception in (False, True):
            with patch.object(c, 'inspect_image', return_value=(['injected corruption'], tree()), side_effect=OSError('injected read failure') if exception else None), patch.object(c, 'transactions_to_replay', return_value=0):
                checked, failed = c.sample_log(log, base, model, self.root, random.Random(1), 1, report)
            self.assertEqual((checked, failed), (1, True))
            self.assertEqual(keep.read_bytes(), base.read_bytes())
            self.assertEqual(Path(str(keep) + '.nbdlog').read_bytes(), log.read_bytes())
            self.assertIn('o0', Path(str(keep) + '.model.json').read_text())
        self.assertEqual(len(reports), 2)


if __name__ == '__main__': unittest.main()
