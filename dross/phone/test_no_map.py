#!/usr/bin/env python3
"""Host tests for the reserved region report, on mainline's fajita tree alone and joined with stock's map."""
from pathlib import Path
import unittest
import fdt
from no_map import (HOST_PAGE, Region, add_stock_regions, covered, mapped_reserved, regions, scanout, trap_regions, windows)

FIXTURE = Path(__file__).parent / 'fixtures/sdm845-oneplus-fajita.dtb'
DROSS_FIXTURE = Path(__file__).parent / 'fixtures/sdm845-oneplus-fajita-dross.dtb'


class MainlineTests(unittest.TestCase):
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

    def test_covered_counts_each_byte_once(self):
        self.assertEqual(covered(self.found), 344297472)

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

    def test_only_the_frame_stays_ram(self):
        self.assertEqual(scanout(self.tree), Region('splash@9d400000', 0x9d400000, 4320 * 2340))
        by_base = {window.base: window for window in windows(trap_regions(self.tree))}
        self.assertNotIn(0x9d400000, by_base)
        self.assertEqual((by_base[0x9dda4000].end, by_base[0x9dda4000].names), (0x9f800000, ['splash@9d400000']))


class UnionTests(unittest.TestCase):
    def setUp(self):
        self.tree = fdt.parse(DROSS_FIXTURE.read_bytes())
        self.found = regions(self.tree)

    def test_the_committed_tree_is_mainline_plus_stock(self):
        self.assertEqual(add_stock_regions(fdt.parse(FIXTURE.read_bytes())).pack(), DROSS_FIXTURE.read_bytes())

    def test_adding_twice_changes_nothing(self):
        self.assertEqual(add_stock_regions(self.tree).pack(), DROSS_FIXTURE.read_bytes())

    def test_one_no_map_span_over_stock_and_mainline_pil(self):
        self.assertEqual(len(self.found), 23)
        self.assertIn(Region('stock-pil-span@96500000', 0x96500000, 0x1800000), self.found)
        self.assertEqual(covered(self.found), 344297472 + 0x100000)  # Only stock's spss goes past mainline's regions.

    def test_mainline_regions_other_nodes_refer_to_are_kept(self):
        names = {region.name for region in self.found}
        self.assertLessEqual({'mba@96500000', 'slpi@96700000', 'spss@97b00000', 'cdsp@95d00000'}, names)

    def test_stocks_larger_cdsp_is_covered(self):
        stock_cdsp = range(0x95d00000, 0x95d00000 + 0x900000, 0x1000)
        inside = lambda at: any(r.base <= at < r.base + r.size for r in self.found)
        self.assertTrue(all(inside(at) for at in stock_cdsp))

    def test_every_moved_stock_region_is_covered(self):
        inside = lambda at: any(r.base <= at < r.base + r.size for r in self.found)
        for base, size in ((0x96600000, 0x200000), (0x96800000, 0x1400000), (0x97c00000, 0x100000)):
            with self.subTest(base=hex(base)):
                self.assertTrue(all(inside(at) for at in range(base, base + size, 0x1000)))

    def test_three_stock_regions_stay_mappable(self):
        kept = {region.name: region[1:] for region in mapped_reserved(self.tree)}
        self.assertEqual(kept, {'bootloader-log@9fff7000': (0x9fff7000, 0x100000), 'param-mem@ac200000': (0xac200000, 0x100000),
                                'ramoops@ac300000': (0xac300000, 0x400000), 'mtp-mem@ac700000': (0xac700000, 0xb00000)})
        no_map = {region.name for region in self.found}
        self.assertFalse(no_map & set(kept))

    def test_trap_windows(self):
        trap = windows(trap_regions(self.tree))
        by_base = {window.base: window for window in trap}
        self.assertEqual(len(trap), 19)
        self.assertEqual(by_base[0x96500000].end, 0x97d00000)
        self.assertEqual(by_base[0x96500000].slack, 0)
        self.assertEqual(by_base[0x95d00000].end, 0x96500000)
        for mapped in mapped_reserved(self.tree):
            self.assertFalse(any(w.base < mapped.base + mapped.size and mapped.base < w.end for w in trap), mapped)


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
