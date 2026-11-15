"""wifi-test-network.py's reading of ~/.config/dross/wifi-test-networks.conf: python3 -m unittest test_wifi_test_network"""
import importlib.util, os, tempfile, unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('wifi_test_network', Path(__file__).with_name('wifi-test-network.py'))
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)


class Conf(unittest.TestCase):
    def conf(self, text, mode=0o600):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = Path(directory.name) / 'wifi-test-networks.conf'
        path.write_text(text)
        os.chmod(path, mode)
        return path

    def test_finds_wpa2_and_open_networks(self):
        path = self.conf('Home\tcorrect horse 42\nCafe\t\n')
        self.assertEqual(tool.network('Home', path), 'correct horse 42')
        self.assertEqual(tool.network('Cafe', path), '')

    def test_refuses_a_file_others_can_read(self):
        with self.assertRaisesRegex(SystemExit, 'chmod 600'):
            tool.network('Home', self.conf('Home\tcorrect horse 42\n', 0o644))

    def test_refuses_a_bad_passphrase_without_printing_it(self):
        with self.assertRaises(SystemExit) as caught:
            tool.network('Home', self.conf('Home\tshort\n'))
        self.assertNotIn('short', str(caught.exception).replace("'Home'", ''))

    def test_missing_network(self):
        with self.assertRaisesRegex(SystemExit, 'not in'):
            tool.network('Elsewhere', self.conf('Home\tcorrect horse 42\n'))

    def test_quoting_keeps_an_ssid_one_word(self):
        self.assertEqual(tool.quoted("it's"), "'it'\\''s'")


if __name__ == '__main__':
    unittest.main()
