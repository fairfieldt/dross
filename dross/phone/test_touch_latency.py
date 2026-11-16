#!/usr/bin/env python3
"""Host tests for touch_latency.py: it reads the lines windowd and qcom-touchd log and tells the two paths apart."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
import touch_latency  # noqa: E402

USERLAND = """[    5.1] qcom-touchd: run 1
[    9.0] windowd: touch report-to-seat us p50 410 p95 900 max 2100 over 256 frames
[   12.0] qcom-touchd: wake-to-seat us p50 2300 p95 2900 max 4000 over 256 frames (300 interrupts, 2 idle checks)
[   15.0] windowd: touch report-to-seat us p50 390 p95 1200 max 1500 over 100 frames
"""
KERNEL = """[    5.1] qcom-touchd: sensor power held
[    9.0] windowd: touch report-to-seat us p50 700 p95 1000 max 1100 over 256 frames
"""


class Latency(unittest.TestCase):
    def test_the_userland_path_with_its_driver_line(self):
        r = touch_latency.parse(USERLAND)
        self.assertEqual(r['path'], 'userland')
        self.assertEqual(r['report_to_seat'], {'windows': 2, 'frames': 356, 'p50_median_us': 390, 'p95_worst_us': 1200,
                                               'max_us': 2100})
        self.assertEqual(r['driver_wake_to_seat']['p50_median_us'], 2300)
        self.assertEqual(r['driver_windows'][0]['interrupts'], 300)
        self.assertNotIn('unmeasured', r)

    def test_the_kernel_path_names_what_it_cannot_measure(self):
        r = touch_latency.parse(KERNEL)
        self.assertEqual((r['path'], r['report_to_seat']['p50_median_us']), ('kernel', 700))
        self.assertIn('12.5 ms', r['unmeasured'])
        self.assertIn('not measured', touch_latency.describe(r))

    def test_no_touch_no_numbers(self):
        r = touch_latency.parse('[ 1.0] qcom-touchd: run 3\n')
        self.assertIsNone(r['report_to_seat'])
        self.assertIn('touch the screen longer', touch_latency.describe(r))


if __name__ == '__main__':
    unittest.main()
