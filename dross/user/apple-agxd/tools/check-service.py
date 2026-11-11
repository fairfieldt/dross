#!/usr/bin/env python3
"""Qualify the owner dispatcher with an explicit CPU-only test backend."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument("--work", type=Path, required=True)
parser.add_argument("--evidence", type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
work = args.work.resolve()
evidence = args.evidence.resolve()
evidence.mkdir(parents=True, exist_ok=False)
harness = work / "harness"
(harness / "src").mkdir(parents=True, exist_ok=True)
crate = root / "dross/user/apple-agxd"
core = root / "dross/user/apple-agx-service"
sources = [crate / "src/service.rs", crate / "src/service_tests.rs", crate / "src/rpc.rs",
           Path(__file__).resolve(), core / "Cargo.toml", *sorted((core / "src").glob("*.rs")),
           *sorted((core / "tests").glob("*.rs")), root / "dross/user/rt/src/owned.rs",
           root / "dross/user/rt/src/sys.rs"]
manifest = {
    "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
    "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    "sources": {str(path.relative_to(root)): sha(path) for path in sources},
    "commands": [], "hardware_operations": 0, "native_gpu_backend": False,
}
(harness / "Cargo.toml").write_text(f'''[package]
name="apple-agx-owner-service-check"
version="0.1.0"
edition="2024"
[workspace]
[dependencies]
dross-abi={{path="{root / 'dross/abi'}"}}
dross-rt={{path="{root / 'dross/user/rt'}",default-features=false}}
apple-agx-service={{path="{core}"}}
''')
(harness / "src/lib.rs").write_text(f'''#![cfg_attr(not(test),no_std)]
#![allow(dead_code)]
extern crate alloc;
#[path="{crate / 'src/rpc.rs'}"]
mod rpc;
#[path="{crate / 'src/service.rs'}"]
mod service;
''')


def run(name, command):
    with (evidence / (name + ".log")).open("w") as log:
        result = subprocess.run(command, cwd=root / "dross", env=os.environ,
                                stdout=log, stderr=subprocess.STDOUT)
    manifest["commands"].append({"name": name, "command": command, "returncode": result.returncode})
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"),
          "--target-dir", str(work / "cargo")]
run("host-tests", ["cargo", "test", *common])
run("core-tests", ["cargo", "test", "--locked", "--offline", "--manifest-path", str(core / "Cargo.toml"),
                   "--target-dir", str(work / "cargo")])
run("aarch64-library", ["cargo", "check", *common, "--target", "aarch64-unknown-none", "--lib"])
run("rv64-library", ["cargo", "check", *common, "--target", "riscv64gc-unknown-none-elf", "--lib"])
run("format", ["rustfmt", "--edition", "2024", "--check", str(crate / "src/service.rs"),
               str(crate / "src/service_tests.rs"), str(core / "src/lifetime.rs"),
               str(core / "tests/lifetime.rs")])
run("diff-check", ["git", "diff", "--check", "--", str(crate / "src/service.rs"),
                   str(crate / "src/service_tests.rs"), str(Path(__file__).resolve()),
                   str(core / "src/lifetime.rs"), str(core / "tests/lifetime.rs")])
manifest["sources_after_build"] = {path: sha(root / path) for path in manifest["sources"]}
manifest["source_changed_during_build"] = [path for path, before in manifest["sources"].items()
                                          if manifest["sources_after_build"][path] != before]
manifest["harness"] = {str(path.relative_to(harness)): path.read_text()
                        for path in harness.rglob("*") if path.is_file()}
manifest["passed"] = not manifest["source_changed_during_build"]
(evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
print(json.dumps({"passed": manifest["passed"], "hardware_operations": 0,
                  "native_gpu_backend": False}, indent=2), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
