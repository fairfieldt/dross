#!/usr/bin/env python3
"""enchilada_dtb's board choice and framebuffer, on a stand-in stock tree and the committed mainline fajita tree."""
from pathlib import Path
import struct
import unittest
import enchilada_dtb
import fdt

FIXTURE = Path(__file__).resolve().parent / 'fixtures/sdm845-oneplus-fajita.dtb'


def stock():
    """The parts of the stock SDM845 v2.1 tree adapt() reads: its splash reservation and /chosen."""
    root = fdt.Node('')
    reserved = fdt.Node('reserved-memory')
    for name in ('#address-cells', '#size-cells'):
        reserved.set(name, struct.pack('>I', 2))
    splash = fdt.Node('cont_splash_region@9d400000')
    splash.set('reg', struct.pack('>QQ', 0x9d400000, 0x2400000))
    reserved.children.append(splash)
    chosen = fdt.Node('chosen')
    chosen.set('bootargs', b'rcupdate.rcu_expedited=1\0')
    root.children += [reserved, chosen]
    return fdt.Fdt(root)


def mainline(compatible):
    tree = fdt.parse(FIXTURE.read_bytes())
    tree.root.set('compatible', compatible)
    return tree


class BoardTreeTests(unittest.TestCase):
    def test_the_mainline_tree_names_the_board(self):
        self.assertEqual(enchilada_dtb.board(fdt.parse(FIXTURE.read_bytes())), 'fajita')
        self.assertEqual(enchilada_dtb.board(mainline(b'oneplus,enchilada\0qcom,sdm845\0')), 'enchilada')
        for other in (b'qcom,sdm845\0', b'oneplus,enchilada\0oneplus,fajita\0qcom,sdm845\0', b'oneplus,fajitas\0'):
            with self.assertRaises(ValueError):
                enchilada_dtb.board(mainline(other))

    def test_each_board_gets_its_panel_height(self):
        for compatible, height in ((b'oneplus,enchilada\0qcom,sdm845\0', 2280),
                                   (b'oneplus,fajita\0qcom,sdm845\0', 2340)):
            tree = enchilada_dtb.adapt(stock(), mainline(compatible))
            fb = tree.find('/chosen/framebuffer@9d400000')
            self.assertEqual((fb.cells('width')[0], fb.cells('height')[0], fb.cells('stride')[0]), (1080, height, 4320))
            self.assertEqual(fb.props['reg'], struct.pack('>QQ', 0x9d400000, 4320 * height))
            self.assertLessEqual(4320 * height, 0x2400000, 'inside the stock splash reservation')
            self.assertIn('no-map', tree.find('/reserved-memory/cont_splash_region@9d400000').props)
            self.assertNotIn('bootargs', tree.find('/chosen').props)
            # Mainline's reservations are added beside stock's, under their own names.
            self.assertTrue(any(n.name == 'mainline-smem@86000000' for n in tree.find('/reserved-memory').children))
            fdt.parse(tree.pack())

    def test_a_different_splash_reservation_is_refused(self):
        tree = stock()
        tree.find('/reserved-memory/cont_splash_region@9d400000').set('reg', struct.pack('>QQ', 0x9d400000, 0x1000000))
        with self.assertRaises(ValueError):
            enchilada_dtb.adapt(tree, fdt.parse(FIXTURE.read_bytes()))


if __name__ == '__main__':
    unittest.main()
