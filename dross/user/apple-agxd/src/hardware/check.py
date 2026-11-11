#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""CPU/source gates for the actual required native Hardware Backend.

No Hardware/Engine is constructed and no device/syscall/firmware operation is
performed. Native execution and the post-job ASC-slot close need root's gate.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
for name in ["work", "evidence", "bootstrap-reference", "queue-reference", "render-reference", "mesa-source"]:
    parser.add_argument("--" + name, type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[5]
crate = root / "dross/user/apple-agxd"
work = args.work.resolve()
evidence = args.evidence.resolve()
if not work.is_relative_to(root / "target"):
    raise SystemExit("--work must be under this checkout's target/")
work.mkdir(parents=True, exist_ok=True)
evidence.mkdir(parents=True, exist_ok=False)
modules = ["owner", "bo", "uat", "bootstrap", "submission", "execution", "rpc", "service", "broker", "hardware"]
sources = sorted({path for name in modules for path in
                  [crate / ("src/" + name + ".rs"), *(crate / "src" / name).rglob("*.rs")] if path.is_file()}
                 | {crate / "src/main.rs", crate / "src/owner_service.rs", crate / "src/diagnostics.rs", crate / "Cargo.toml",
                    crate / "tests/broker_backend.rs", crate / "src/service_tests.rs", crate / "src/broker_tests.rs",
                    crate / "src/submission_tests.rs", root / "dross/Cargo.lock", Path(__file__).resolve()}
                 | set((root / "dross/user/apple-agx/src").rglob("*.rs")))
manifest = {"source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
            "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
            "sources": {str(path.relative_to(root)): sha(path) for path in sources},
            "commands": [], "hardware_operations": 0, "hardware_instances": 0, "engine_instances": 0}


def save():
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def run(name, command, environment=None):
    environment = environment or {}
    with (evidence / (name + ".log")).open("w") as log:
        result = subprocess.run(command, cwd=root, env={**os.environ, **environment}, stdout=log, stderr=subprocess.STDOUT)
    manifest["commands"].append({"name": name, "command": command, "environment": environment, "returncode": result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


# Reproduce the frozen Engine's actual selected-enum context packet and pinned
# C mixed command vector; never use another task's generated vectors or binaries.
base = work / "execution-base"
run("execution-dependency", ["python3", str(crate / "src/execution/check.py"), "--work", str(base),
                            "--evidence", str(evidence / "execution-dependency"),
                            "--bootstrap-reference", str(args.bootstrap_reference.resolve()),
                            "--queue-reference", str(args.queue_reference.resolve()),
                            "--render-reference", str(args.render_reference.resolve()),
                            "--mesa-source", str(args.mesa_source.resolve())])
harness = base / "harness"
(harness / "src/lib.rs").write_text('''#![no_std]
#![allow(dead_code,unused_imports)]
extern crate alloc;
#[cfg(test)] extern crate std;
''' + "".join(f'#[path="{crate / "src" / (name + ".rs")}"] mod {name};\n' for name in modules))
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"), "--target-dir", str(base / "cargo")]
environment = {"AGX_SUBMISSION_FIXTURE": str(base / "submission-uapi.bin"),
               "AGX_EXECUTION_CONTEXT_FIXTURE": str(base / "context-source.bin")}
run("host-tests", ["cargo", "test", *common], environment)
run("aarch64-library", ["cargo", "check", *common, "--target", "aarch64-unknown-none", "--lib"])
run("rv64-library", ["cargo", "check", *common, "--target", "riscv64gc-unknown-none-elf", "--lib"])
run("production-owner", ["cargo", "check", "--locked", "--offline", "--manifest-path", str(root / "dross/Cargo.toml"),
                         "--target-dir", str(base / "cargo"), "--target", "aarch64-unknown-none", "-p", "apple-agxd"])
owned = [crate / "src/hardware.rs", *sorted((crate / "src/hardware").glob("*.rs"))]
run("format", ["rustfmt", "--edition", "2024", "--check", *map(str, owned)])
run("diff-check", ["git", "diff", "--check", "--", *map(str, owned), str(Path(__file__).resolve())])
manifest["sources_after"] = {path: sha(root / path) for path in manifest["sources"]}
manifest["changed_sources"] = [path for path, before in manifest["sources"].items() if manifest["sources_after"][path] != before]
manifest["harness"] = {str(path.relative_to(harness)): path.read_text() for path in harness.rglob("*") if path.is_file()}
manifest["passed"] = not manifest["changed_sources"]
save()
print(json.dumps({"passed": manifest["passed"], "changed_sources": manifest["changed_sources"], "hardware_operations": 0}), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
