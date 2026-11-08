"""Architecture binding when both desktop packagers are importable."""
import importlib.util
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ArchitectureTests(unittest.TestCase):
    def test_arm_builder_ignores_riscv_search_path_and_cached_module(self):
        riscv = load('riscv_tools_test', HERE.parent / 'rv64/fetch_tools.py')
        self.assertEqual(json.loads(riscv.LOCK.read_text())['architecture'], 'riscv64')
        # Match the external build wrapper, including a previously cached
        # architecture's module. Importing the builder performs no downloads.
        with patch.object(sys, 'path', [str(HERE), *sys.path]), patch.dict(sys.modules, {'fetch_tools': riscv}):
            builder = load('arm_builder_test', HERE / 'build-desktop.py')
        self.assertEqual(builder.fetch_tools.__globals__['LOCK'], HERE / 'tools-aarch64.lock')
        self.assertEqual(json.loads(builder.fetch_tools.__globals__['LOCK'].read_text())['architecture'], 'aarch64')
        self.assertIs(builder.configure_tool_root, builder.tools_module.configure_root)
        self.assertIsNot(builder.fetch_tools, riscv.pack)


if __name__ == '__main__':
    unittest.main()
