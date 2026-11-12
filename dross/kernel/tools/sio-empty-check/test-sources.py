#!/usr/bin/env python3
"""Negative controls for pinned-source, layout, DTB and activation checks."""
import argparse
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

parser = argparse.ArgumentParser(description=__doc__)
for name in ["sources", "layout-binary", "dtb", "repo"]:
    parser.add_argument("--" + name, type=Path, required=True)
args = parser.parse_args()
spec = importlib.util.spec_from_file_location("check_sources", Path(__file__).with_name("check-sources.py"))
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)
texts = checker.primary(args.sources)


class Controls(unittest.TestCase):
    def test_actual_pins_and_layouts(self):
        self.assertEqual(self.check()["status"], "pass")

    def check(self, **changes):
        values = dict(sources=args.sources, layout_binary=args.layout_binary, dtb=args.dtb, repo=args.repo)
        values.update(changes)
        return checker.check(**values)

    def test_one_bit_source_change(self):
        with tempfile.TemporaryDirectory(dir=args.sources, prefix="source-control-") as work:
            work = Path(work)
            for name in checker.PINS:
                data = (args.sources / name).read_bytes()
                if name == "linux-dart.c":
                    data = bytes([data[0] ^ 1]) + data[1:]
                (work / name).write_bytes(data)
            with self.assertRaisesRegex(ValueError, "primary source hash"):
                self.check(sources=work)

    def test_wrong_compiled_profile(self):
        layouts = {name: checker.linux(texts["linux-dart.c"], name) for name in ["t8103", "t8110"]}
        layouts["t8110"]["translate"] = layouts["t8103"]["translate"]
        with patch.object(checker.subprocess, "check_output", return_value=json.dumps(layouts)):
            with self.assertRaisesRegex(ValueError, "differs from pinned Linux"):
                self.check()

    def test_m1n1_disagreement(self):
        text = texts["m1n1-dart8110.py"].replace("TRANSLATE_ENABLE = 0", "TRANSLATE_ENABLE = 7")
        with self.assertRaisesRegex(ValueError, "m1n1 translate"):
            checker.m1n1(text, "t8110", checker.linux(texts["linux-dart.c"], "t8110"))

    def test_wrong_retained_dtb(self):
        with tempfile.TemporaryDirectory(dir=args.sources, prefix="dtb-control-") as work:
            path = Path(work) / "wrong.dtb"
            data = args.dtb.read_bytes()
            path.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
            with self.assertRaisesRegex(ValueError, "retained DTB hash"):
                self.check(dtb=path)

    def test_native_import_closes_qualification(self):
        with tempfile.TemporaryDirectory(dir=args.sources, prefix="native-control-") as work:
            repo = Path(work)
            source = repo / "dross/kernel/src"
            source.mkdir(parents=True)
            (source / "native.rs").write_text("mod sio_empty_policy;\n")
            with self.assertRaisesRegex(ValueError, "unexpected native policy import"):
                self.check(repo=repo)


unittest.main(argv=[__file__], verbosity=2)
