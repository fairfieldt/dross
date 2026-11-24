"""A temporary browser qualification image can use the Oscar disk but cannot initialize it."""
import unittest
import shell_image


class Probe(unittest.TestCase):
    def test_probe(self):
        s = shell_image.configuration('enchilada', 240000, preserve_disk=True)
        self.assertIn('%disk-preserve=1', s)
        self.assertIn('%uuid=0f5ca7d1-5c00-4d15-8000-70686f6e6521', s)
        for word in ('%disk-fresh=', '%format=1', '%replace=', 'service boot-slots ', 'send bootgood ', '%writable=1',
                     'service qcom-wland ', 'service modemd ', 'service phone-modemd ', '/etc/linux-root.sh ', '/etc/user-data.sh '):
            self.assertNotIn(word, s)

    def test_not_an_install_or_fresh_disk(self):
        for board, ms, fresh in [('enchilada', None, False), ('enchilada', 30000, True), ('fajita', 30000, False)]:
            with self.assertRaises(ValueError):
                shell_image.configuration(board, ms, fresh_disk=fresh, preserve_disk=True)
        self.assertIn('%format=1', shell_image.configuration('enchilada', None))
