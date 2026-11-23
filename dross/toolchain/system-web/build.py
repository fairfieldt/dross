#!/usr/bin/env python3
"""Build the native server with the pinned Oscar networking dependencies."""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
SDK = HERE.parent
sys.path.insert(0, str(SDK.parent / "desktop/browser/tools"))
import native_sources

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--arch", choices=["x86_64", "aarch64", "riscv64"], default="x86_64")
parser.add_argument("--test-host", action="store_true", help="Run the HTTP route tests on the host")
args = parser.parse_args()

components = ["mio", "socket2", "tokio"]
native_sources.OUT = HERE / "target"
with native_sources.source_locks(components):
    with tempfile.TemporaryDirectory(dir=native_sources.OUT) as temp:
        native_sources.prepare_components(components, Path(temp) / "records")
    if args.test_host:
        subprocess.run(["cargo", "test", "--locked"], cwd=HERE, check=True)
    else:
        subprocess.run([sys.executable, str(SDK / "build.py"), "--arch", args.arch,
                        str(HERE / "Cargo.toml")], check=True)
