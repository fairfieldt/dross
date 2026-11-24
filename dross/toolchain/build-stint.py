#!/usr/bin/env python3
"""Build a Stint checkout with the native Oscar SDK and its pinned dependencies."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys

import prepare

sdk = prepare.HERE
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("source", type=Path, help="Stint source checkout")
parser.add_argument("--arch", choices=["x86_64", "aarch64", "riscv64"], default="x86_64")
args = parser.parse_args()
source = args.source.resolve()
out = prepare.OUT / "stint-src"
out.mkdir(parents=True, exist_ok=True)


sys.path.insert(0, str(sdk / "stint"))
from dependencies import dependency, native_env, stage_native

# Preserve workspace-relative source paths, including new platform modules.
staged = out / "stint"
if staged.exists():
    shutil.rmtree(staged)
shutil.copytree(source / "crates", staged / "crates")
for name in ["Cargo.toml", "Cargo.lock"]:
    shutil.copy2(source / name, staged / name)
metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=source
))
patches = stage_native(metadata, out)
for package in ["stint", "supervisor"]:
    manifest = staged / "crates" / package / "Cargo.toml"
    dependency(manifest, "dross-host", sdk / "host")
    dependency(manifest, "dross-rt", sdk.parent / "user/rt", default=False)
dependency(staged / "crates/stint/Cargo.toml", "dross-c-runtime", sdk / "c-runtime")
with (staged / "crates/stint/src/main.rs").open("a") as f:
    f.write('\n#[cfg(target_os = "dross")]\nextern crate dross_c_runtime;\n')
command = [sys.executable, sdk / "build.py", "--arch", args.arch, "--bin", "stint"]
for patch in patches:
    command.extend(["--config", patch])
subprocess.run([*command, staged / "crates/stint/Cargo.toml"], check=True, env=native_env(args.arch))
