#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Source/CPU gates for the separate isolation and close-after-compute entries.

The native binary is checked, never launched. Only root may run its real M2
fences/guard checks. This is not a substitute for that hardware acceptance.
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
for name in ["work", "evidence", "mesa-source", "payload"]:
    parser.add_argument("--" + name, type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
crate = root / "dross/user/apple-agxd"
work = args.work.resolve()
if not work.is_relative_to(root / "target"):
    raise SystemExit("--work must be inside this checkout's target/")
work.mkdir(parents=True, exist_ok=True)
evidence = args.evidence.resolve()
evidence.mkdir(parents=True, exist_ok=False)
mesa = args.mesa_source.resolve()
payload = args.payload.resolve()
header = mesa / "include/drm-uapi/asahi_drm.h"
if sha(header) != "69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89":
    raise SystemExit("unqualified Mesa UAPI header")
if payload.stat().st_size != 400 or sha(payload) != "7975fe50794b92fa817af245937db9ba4328a12d8168fe47a504ead8c9c6e21a":
    raise SystemExit("unqualified public fill pack")
if "target" in payload.parts and not payload.is_relative_to(root / "target"):
    raise SystemExit("do not read another checkout's target/")

rust_owned = [crate / ("tests/" + name) for name in [
    "shader_isolation_native.rs", "shader_isolation_vectors.rs", "shader_fixture.rs",
    "close_after_compute_native.rs", "close_sequence.rs"]]
owned = [*rust_owned, crate / "tools/shader-isolation-uapi.c", Path(__file__).resolve()]
shared = (crate / "tests/shader_fixture.rs").read_text()
# Exact byte identities from the actual five-submit hallow isolation acceptance
# source (a4233339), including its strict payload WRITE/EXEC attenuation check.
preserved = {
    "bootstrap_inputs": ("struct Inputs {", "\nstruct Response {", "434d3e78ea441fe825bf3169c9af3692cb8ccbe14b37fa30850c36ae761fb624"),
    "client": ("impl Client {", "\nstruct Buffer {", "02391061c588db8f763f399df1a3d15a269318566454b842a83d5c724ef652f9"),
    "buffer": ("struct Buffer {", "\nstruct Realm {", "5ba772c1a98c487ec7eb8fbaad52caeaeb044bf161e95468764f4e0d3e6203f9"),
    "realm": ("impl Realm {", "\nstruct Harness {", "7beeeabe9a82d6763c4c5e420c658c5dc10f016a4adff32473354f92a70e50d1"),
    "five_submit_harness": ("impl Harness {", "\n    fn report(", "e82ee674ef175bde00e13949f1811c91defd2bb486dd911f3a027b0617104a28"),
}
preserved_hashes = {}
for name, (start, end, expected) in preserved.items():
    first = shared.index(start)
    actual = hashlib.sha256(shared[first:shared.index(end, first)].encode()).hexdigest()
    if actual != expected:
        raise SystemExit("hardware-qualified isolation source changed: " + name)
    preserved_hashes[name] = actual
sources = sorted(set(owned + [crate / "src/payload.rs", crate / "src/submission.rs",
                             crate / "src/submission_tests.rs", crate / "tools/submission-uapi-fixture.c",
                             root / "dross/toolchain/mesa/zink/fill-pack.py",
                             root / "dross/toolchain/mesa/zink/fill-pack.c"]) |
                 {p for name in ["user/apple-agx", "user/apple-agx-service", "user/rt", "abi"]
                  for p in (root / "dross" / name).rglob("*")
                  if p.is_file() and "target" not in p.parts and (p.suffix == ".rs" or p.name == "Cargo.toml")})
references = [header, mesa / "include/drm-uapi/drm.h", payload]
manifest = {
    "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
    "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    "sources": {str(p.relative_to(root)): sha(p) for p in sources},
    "references": {str(p): sha(p) for p in references},
    "commands": [], "hardware_operations": 0, "native_launches": 0,
    "preserved_native_isolation_segments": preserved_hashes,
    "native_entries": ["apple-agx-isolation", "apple-agx-closecheck"],
    "scope": "trusted harness, two restricted connections; GPU-VM protection, not two-process CPU isolation",
}


def save():
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def run(name, command, environment=None, binary=None):
    environment = environment or {}
    with (evidence / (name + ".log")).open("w") as log:
        if binary is None:
            result = subprocess.run(command, cwd=root, env={**os.environ, **environment},
                                    stdout=log, stderr=subprocess.STDOUT)
        else:
            with binary.open("wb") as output:
                result = subprocess.run(command, cwd=root, env={**os.environ, **environment},
                                        stdout=output, stderr=log)
    manifest["commands"].append({"name": name, "command": command,
                                 "environment": environment, "returncode": result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


isolation = work / "isolation-uapi.bin"
submission = work / "submission-uapi.bin"
for stem, source, target, arguments in [
    ("isolation", "shader-isolation-uapi.c", isolation, [str(payload)]),
    ("submission", "submission-uapi-fixture.c", submission, []),
]:
    executable = work / (stem + "-uapi")
    run(stem + "-c-build", ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", str(header.parent),
                            str(crate / "tools" / source), "-o", str(executable)])
    run(stem + "-c-vector", [str(executable), *arguments], binary=target)
manifest["vectors"] = {p.name: {"bytes": p.stat().st_size, "sha256": sha(p)}
                       for p in [isolation, submission]}

harness = work / "harness"
(harness / "src").mkdir(parents=True, exist_ok=True)
(harness / "Cargo.toml").write_text(f'''[package]
name="apple-agx-shader-isolation-check"
version="0.1.0"
edition="2024"
autobins=false
[workspace]
[dependencies]
apple-agx={{path="{root / 'dross/user/apple-agx'}"}}
apple-agx-service={{path="{root / 'dross/user/apple-agx-service'}"}}
dross-rt={{path="{root / 'dross/user/rt'}"}}
dross-abi={{path="{root / 'dross/abi'}"}}
sha2={{version="0.10",default-features=false}}
[[bin]]
name="apple-agx-isolation"
path="{crate / 'tests/shader_isolation_native.rs'}"
test=false
bench=false
[[bin]]
name="apple-agx-closecheck"
path="{crate / 'tests/close_after_compute_native.rs'}"
test=false
bench=false
''')
(harness / "src/lib.rs").write_text(f'''#![no_std]
#![allow(dead_code)]
extern crate alloc;
#[cfg(test)] extern crate std;
#[path="{crate / 'src/payload.rs'}"] mod payload;
#[path="{crate / 'src/submission.rs'}"] mod submission;
#[path="{crate / 'tests/shader_isolation_vectors.rs'}"] mod vectors;
#[path="{crate / 'tests/close_sequence.rs'}"] mod close_sequence;
''')
environment = {"DROSS_AGX_FILL_FIXTURE": str(payload),
               "DROSS_AGX_ISOLATION_UAPI": str(isolation),
               "AGX_SUBMISSION_FIXTURE": str(submission)}
run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"),
          "--target-dir", str(work / "cargo")]
run("host-tests", ["cargo", "test", *common, "--lib"], environment)
for name, target in [("aarch64", "aarch64-unknown-none"), ("rv64", "riscv64gc-unknown-none-elf")]:
    run(name + "-native-check", ["cargo", "check", *common, "--target", target, "--bins"])
run("format", ["rustfmt", "--edition", "2024", "--config", "skip_children=true", "--check", *map(str, rust_owned)])
run("diff-check", ["git", "diff", "--check", "--", *map(str, owned)])
manifest["harness"] = {str(p.relative_to(harness)): p.read_text()
                       for p in harness.rglob("*") if p.is_file()}
manifest["sources_after"] = {p: sha(root / p) for p in manifest["sources"]}
manifest["changed_sources"] = [p for p, before in manifest["sources"].items()
                               if manifest["sources_after"][p] != before]
manifest["references_after"] = {p: sha(Path(p)) for p in manifest["references"]}
manifest["changed_references"] = [p for p, before in manifest["references"].items()
                                  if manifest["references_after"][p] != before]
manifest["passed"] = not manifest["changed_sources"] and not manifest["changed_references"]
save()
print(json.dumps({"passed": manifest["passed"], "hardware_operations": 0, "native_launches": 0}), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
