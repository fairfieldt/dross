#!/usr/bin/env python3
"""Build Stint and run its loop and supervisor inside native Oscar."""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent
sdk = here.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("source", type=Path, help="Stint checkout with the Oscar backend")
parser.add_argument("--out", type=Path, required=True, help="Fresh directory for VM output")
args = parser.parse_args()
subprocess.run([sys.executable, sdk / "build-stint.py", args.source.resolve()], check=True)
subprocess.run([sys.executable, sdk / "build.py", here / "check/Cargo.toml"], check=True)
subprocess.run([sys.executable, sdk / "build.py", sdk / "trash-sh/Cargo.toml"], check=True)
build = sdk / "target/build/x86_64-unknown-dross/release"
with tempfile.TemporaryDirectory(dir=sdk / "target", prefix="stint-fixture-") as tmp:
    fixture = Path(tmp)
    (fixture / "bin").mkdir()
    for name in ("stint", "stint-check"):
        shutil.copy2(build / name, fixture / "bin" / name)
    shutil.copy2(build / "oscar-sh", fixture / "bin/sh")
    subprocess.run([sys.executable, sdk / "test-vm.py", "--filesystem", "--audit",
                    "--program", build / "stint-check", "--fixture", fixture,
                    "--marker", "stint-check: loop receipts", "--out", args.out.resolve()],
                   check=True)
