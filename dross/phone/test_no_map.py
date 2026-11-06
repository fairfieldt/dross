#!/usr/bin/env python3
"""Host tests for the no-map report, on fajita's compiled tree."""
from pathlib import Path
import unittest
import fdt
from no_map import HOST_PAGE, Region, regions, scanout, windows

FIXTURE = Path(__file__).parent / 'fixtures/sdm845-oneplus-fajita.dtb'


class FajitaTests(unittest.TestCase):
    def setUp(self):
        self.tree = fdt.parse(FIXTURE.read_bytes())
        self.found = regions(self.tree)
        self.by_name = {region.name: region for region in self.found}

    def test_all_22_regions_at_328_35_mib(self):
        self.assertEqual(len(self.found), 22)
        self.assertEqual(sum(region.size for region in self.found), 344297472)
        self.assertEqual(round(sum(region.size for region in self.found) / (1024 * 1024), 2), 328.35)

    def test_the_two_regions_an_earlier_parse_dropped(self):
        self.assertEqual(self.by_name['removed-region@88f00000'][1:], (0x88f00000, 0x1c00000))
        self.assertEqual(self.by_name['rmtfs-region@f5b00000'][1:], (0xf5b00000, 0x202000))

    def test_regions_that_are_not_no_map_are_left_out(self):
        self.assertNotIn('ramoops@ac300000', self.by_name)
        self.assertIn('splash@9d400000', self.by_name)
        self.assertIn('hyp-mem@85700000', self.by_name)

    def test_regions_do_not_overlap(self):
        for lower, upper in zip(self.found, self.found[1:]):
            self.assertLessEqual(lower.base + lower.size, upper.base)

    def test_windows_are_host_pages_and_cover_every_region(self):
        trap = windows(self.found)
        for window in trap:
            self.assertEqual(window.base % HOST_PAGE, 0)
            self.assertEqual(window.end % HOST_PAGE, 0)
        for region in self.found:
            self.assertTrue(any(w.base <= region.base and region.base + region.size <= w.end for w in trap), region)
        for lower, upper in zip(trap, trap[1:]):
            self.assertLessEqual(lower.end, upper.base)

    def test_windows_the_report_works_out(self):
        by_base = {window.base: window for window in windows(self.found)}
        ipa = by_base[0x8c410000]
        self.assertEqual(ipa.end, 0x8c418000)
        self.assertEqual(ipa.names, ['ipa-gsi@8c410000', 'gpu@8c415000'])
        self.assertEqual(ipa.slack, 0x1000)
        self.assertEqual(by_base[0x8c400000].end, 0x8c410000)
        rmtfs = by_base[0xf5b00000]
        self.assertEqual(rmtfs.end, 0xf5d04000)
        self.assertEqual(rmtfs.slack, 0x2000)
        self.assertEqual(sum(window.slack for window in by_base.values()), 0x3000)
        self.assertEqual(len(by_base), 21)

    def test_framebuffer_stays_ram(self):
        self.assertEqual(scanout(self.tree), 'splash@9d400000')


class WindowTests(unittest.TestCase):
    def test_touching_regions_stay_apart_and_overlapping_rounds_merge(self):
        touching = [Region('a', 0x4000, 0x4000), Region('b', 0x8000, 0x4000)]
        self.assertEqual([(w.base, w.end) for w in windows(touching)], [(0x4000, 0x8000), (0x8000, 0xc000)])
        same_page = [Region('a', 0x4000, 0x1000), Region('b', 0x6000, 0x1000)]
        merged = windows(same_page)
        self.assertEqual([(w.base, w.end, w.slack) for w in merged], [(0x4000, 0x8000, 0x2000)])

    def test_overlapping_regions_count_once_in_slack(self):
        overlapping = [Region('a', 0x4000, 0x3000), Region('b', 0x5000, 0x3000)]
        self.assertEqual(windows(overlapping)[0].slack, 0)

    def test_tree_without_reserved_memory(self):
        tree = fdt.Fdt(fdt.Node(''))
        self.assertEqual(regions(tree), [])


if __name__ == '__main__':
    unittest.main()
