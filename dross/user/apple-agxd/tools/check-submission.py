#!/usr/bin/env python3
"""Check immutable owner plans against pinned Mesa and Aurora source inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import xml.etree.ElementTree as ET


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument("--work", type=Path, required=True)
parser.add_argument("--evidence", type=Path, required=True)
parser.add_argument("--mesa-source", type=Path, required=True)
parser.add_argument("--queue-source", type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
work = args.work.resolve()
evidence = args.evidence.resolve()
evidence.mkdir(parents=True, exist_ok=False)
mesa = args.mesa_source.resolve()
queue = args.queue_source.resolve()
crate = root / "dross/user/apple-agxd"
hardware = root / "dross/user/apple-agx"
core = root / "dross/user/apple-agx-service"
header = mesa / "include/drm-uapi/asahi_drm.h"
expected_header = "69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89"
if sha(header) != expected_header:
    raise SystemExit("unqualified Mesa UAPI header")
# The canonical digest comes from the already-qualified protocol source ledger.
ledger = (hardware / "tools/check-queue.py").read_text()
import re
match = re.search(r"['\"]queue-mod.rs['\"]\s*:\s*['\"]([a-f0-9]{64})['\"]", ledger)
if not match or sha(queue) != match.group(1):
    raise SystemExit("unqualified queue/mod.rs source")
xml = mesa / "src/asahi/genxml/cmdbuf.xml"
sampler = ET.parse(xml).find(".//struct[@name='Sampler']")
if sampler is None or sampler.get("size") != "8":
    raise SystemExit("unqualified sampler entry stride")
decode = (mesa / "src/asahi/lib/decode.c").read_text()
if "helper & ~1" not in decode or any(f"c->{name}.usc & ~0x7" not in decode for name in ["bg", "eot", "partial_bg", "partial_eot"]):
    raise SystemExit("unqualified USC tag masks")
source_inputs = [header, mesa / "include/drm-uapi/drm.h", xml,
                 mesa / "src/asahi/lib/decode.c", mesa / "src/asahi/lib/agx_device.h",
                 mesa / "src/asahi/vulkan/hk_queue.c", mesa / "src/asahi/vulkan/hk_device.c",
                 mesa / "src/gallium/drivers/asahi/agx_state.c", queue]
sources = [crate / "src/submission.rs", crate / "src/submission_tests.rs",
           crate / "tests/submission_allocation.rs", crate / "tools/submission-uapi-fixture.c", Path(__file__).resolve(),
           *sorted((hardware / "src").rglob("*.rs")), *sorted((core / "src").glob("*.rs"))]
manifest = {"source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
            "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
            "sources": {str(p.relative_to(root)): sha(p) for p in sources},
            "references": {str(p): sha(p) for p in source_inputs}, "commands": [],
            "hardware_operations": 0, "private_dma_allocations": 0, "uat_operations": 0}
harness = work / "harness"
(harness / "src").mkdir(parents=True, exist_ok=True)
(harness / "Cargo.toml").write_text(f'''[package]
name="apple-agx-submission-check"
version="0.1.0"
edition="2024"
[workspace]
[features]
allocation-fixture=[]
[dependencies]
apple-agx={{path="{hardware}"}}
apple-agx-service={{path="{core}"}}
[[bin]]
name="submission-allocation"
path="{crate / 'tests/submission_allocation.rs'}"
required-features=["allocation-fixture"]
test=false
bench=false
''')
(harness / "src/lib.rs").write_text(f'''#![cfg_attr(not(test),no_std)]
#![allow(dead_code)]
extern crate alloc;
#[path="{crate / 'src/submission.rs'}"]
mod submission;
''')


def save():
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def run(name, command, environment=None, binary=None):
    environment = environment or {}
    with (evidence / (name + ".log")).open("w") as log:
        if binary is None:
            result = subprocess.run(command, cwd=root, env={**os.environ, **environment}, stdout=log, stderr=subprocess.STDOUT)
        else:
            with binary.open("wb") as output:
                result = subprocess.run(command, cwd=root, env={**os.environ, **environment}, stdout=output, stderr=log)
    manifest["commands"].append({"name": name, "command": command, "environment": environment, "returncode": result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


vector = work / "submission-uapi.bin"
run("actual-c-build", ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", str(header.parent),
                        str(crate / "tools/submission-uapi-fixture.c"), "-o", str(work / "submission-uapi-fixture")])
run("actual-c-vector", [str(work / "submission-uapi-fixture")], binary=vector)
manifest["c_vector"] = {"sha256": sha(vector), "bytes": vector.stat().st_size}
run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"), "--target-dir", str(work / "cargo")]
run("host-tests", ["cargo", "test", *common], {"AGX_SUBMISSION_FIXTURE": str(vector)})
run("allocation-failure", ["cargo", "run", *common, "--features", "allocation-fixture", "--bin", "submission-allocation"])
run("aarch64-library", ["cargo", "check", *common, "--target", "aarch64-unknown-none", "--lib"])
run("rv64-library", ["cargo", "check", *common, "--target", "riscv64gc-unknown-none-elf", "--lib"])
run("hardware-core-tests", ["cargo", "test", "--locked", "--offline", "--manifest-path", str(root / "dross/Cargo.toml"),
                            "--target-dir", str(work / "cargo"), "-p", "apple-agx", "--lib"])
run("format", ["rustfmt", "--edition", "2024", "--check", str(crate / "src/submission.rs"),
               str(crate / "src/submission_tests.rs"), str(crate / "tests/submission_allocation.rs")])
run("diff-check", ["git", "diff", "--check", "--", str(crate / "src/submission.rs"),
                   str(crate / "src/submission_tests.rs"), str(crate / "tests/submission_allocation.rs"),
                   str(crate / "tools/submission-uapi-fixture.c"), str(Path(__file__).resolve())])
manifest["sources_after_build"] = {path: sha(root / path) for path in manifest["sources"]}
manifest["sources_changed_during_build"] = [p for p, before in manifest["sources"].items() if manifest["sources_after_build"][p] != before]
manifest["references_after_build"] = {p: sha(Path(p)) for p in manifest["references"]}
manifest["references_changed_during_build"] = [p for p, before in manifest["references"].items() if manifest["references_after_build"][p] != before]
manifest["harness"] = {str(p.relative_to(harness)): p.read_text() for p in harness.rglob("*") if p.is_file()}
manifest["passed"] = not manifest["sources_changed_during_build"] and not manifest["references_changed_during_build"]
save()
print(json.dumps({"passed": manifest["passed"], "hardware_operations": 0, "private_dma_allocations": 0, "uat_operations": 0}), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
