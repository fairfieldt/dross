"""A staged root must not silently reuse BusyBox from another configuration."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from stage import check_busybox


class BusyboxProvenance(unittest.TestCase):
    def test_configuration_and_binary_must_both_match(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            config, binary, manifest = (root / name for name in ('config', 'busybox', 'manifest'))
            config.write_bytes(b'CONFIG_EXTRA_CFLAGS="-DBB_GLOBAL_CONST="\n')
            binary.write_bytes(b'current build')
            record = {
                'configuration_sha256': hashlib.sha256(config.read_bytes()).hexdigest(),
                'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
            }
            manifest.write_text(json.dumps({'busybox': record}))
            check_busybox(config, binary, manifest)
            for path in (config, binary):
                original = path.read_bytes()
                path.write_bytes(original + b'changed')
                with self.assertRaises(SystemExit):
                    check_busybox(config, binary, manifest)
                path.write_bytes(original)
            for missing in ('{}', '{invalid'):
                manifest.write_text(missing)
                with self.assertRaises(SystemExit):
                    check_busybox(config, binary, manifest)


if __name__ == '__main__':
    unittest.main()
