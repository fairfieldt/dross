#!/usr/bin/env python3
"""Build and exercise the native envelope fixture in an AArch64 CPU guest."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import subprocess
import time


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
(work / "inputs").mkdir(parents=True, exist_ok=True)
crate = root / "dross/user/apple-agxd"
manifest = {
    "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
    "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    "hardware_operations": 0,
    "gpu_backend_calls": 0,
    "sources": {str(path.relative_to(root)): sha(path) for path in [
        crate / "src/rpc.rs", crate / "tests/rpc_native.rs", Path(__file__).resolve(),
        root / "dross/user/apple-agx-service/src/wire.rs", root / "dross/user/rt/src/owned.rs",
        root / "dross/user/rt/src/sys.rs"]},
    "commands": [],
}
kernel_inputs = sorted(set(path for directory in ["kernel", "abi", "bootinfo", "pmm", "user/rt"]
                           for path in (root / "dross" / directory).rglob("*.rs"))
                       | set((root / "dross/kernel").glob("*.ld"))
                       | {root / "dross/Cargo.lock", root / "dross/kernel/Cargo.toml"})
manifest["kernel_sources"] = {str(path.relative_to(root)): sha(path) for path in kernel_inputs}
(harness / "Cargo.toml").write_text(f'''[package]
name="apple-agx-rpc-check"
version="0.1.0"
edition="2024"
[workspace]
[features]
native-fixture=["dross-rt/runtime"]
[dependencies]
dross-abi={{path="{root / 'dross/abi'}"}}
dross-rt={{path="{root / 'dross/user/rt'}",default-features=false}}
apple-agx-service={{path="{root / 'dross/user/apple-agx-service'}"}}
[[bin]]
name="rpc-native"
path="{crate / 'tests/rpc_native.rs'}"
required-features=["native-fixture"]
test=false
bench=false
[profile.release]
panic="abort"
debug=0
''')
(harness / "src/lib.rs").write_text(f'''#![cfg_attr(not(test),no_std)]
#![allow(dead_code)]
extern crate alloc;
#[path="{crate / 'src/rpc.rs'}"]
mod rpc;
''')
(harness / "build.rs").write_text(f'''fn main() {{
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("none") {{
        println!("cargo:rustc-link-arg-bins=-T{root / 'dross/user/user.ld'}");
    }}
}}
''')


def run(name, command, environment=None):
    environment = environment or {}
    with (evidence / (name + ".log")).open("w") as log:
        result = subprocess.run(command, cwd=root / "dross", env={**os.environ, **environment},
                                stdout=log, stderr=subprocess.STDOUT)
    manifest["commands"].append({"name": name, "command": command, "environment": environment,
                                 "returncode": result.returncode})
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"),
          "--target-dir", str(work / "cargo")]
run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
run("host-tests", ["cargo", "test", *common])
run("aarch64-library", ["cargo", "check", *common, "--target", "aarch64-unknown-none", "--lib"])
run("rv64-library", ["cargo", "check", *common, "--target", "riscv64gc-unknown-none-elf", "--lib"])
run("native-fixture", ["cargo", "build", *common, "--release", "--target", "aarch64-unknown-none",
                       "--features", "native-fixture", "--bin", "rpc-native"])
fixture = work / "inputs/rpc-native.elf"
run("module", ["python3", str(root / "dross/rv64/module.py"),
               str(work / "cargo/aarch64-unknown-none/release/rpc-native"), str(fixture)])
run("kernel", ["cargo", "build", "--locked", "--offline", "--manifest-path", str(root / "dross/Cargo.toml"),
               "--target-dir", str(work / "cargo"), "--release", "--config", "profile.release.debug=0",
               "--target", "aarch64-unknown-none-softfloat", "-p", "dross", "--features", "audit-test"],
    {"DROSS_A64_INIT": str(fixture)})
image = work / "inputs/dross.Image"
run("image", ["python3", str(root / "dross/aarch64/image.py"),
              str(work / "cargo/aarch64-unknown-none-softfloat/release/dross"), str(image)])
manifest["inputs"] = {str(path.relative_to(work)): sha(path) for path in [fixture, image]}
manifest["harness"] = {str(path.relative_to(harness)): path.read_text()
                       for path in harness.rglob("*") if path.is_file()}
manifest["sources_after_build"] = {path: sha(root / path) for path in manifest["sources"]}
manifest["source_changed_during_build"] = [path for path, before in manifest["sources"].items()
                                          if manifest["sources_after_build"][path] != before]
manifest["kernel_sources_after_build"] = {path: sha(root / path) for path in manifest["kernel_sources"]}
manifest["kernel_source_changed_during_build"] = [path for path, before in manifest["kernel_sources"].items()
                                                 if manifest["kernel_sources_after_build"][path] != before]
command = ["qemu-system-aarch64", "-machine", "virt,gic-version=3", "-accel", "hvf", "-cpu", "host",
           "-smp", "8", "-m", "4G", "-kernel", str(image), "-nographic", "-monitor", "none", "-no-reboot", "-nic", "none"]
manifest["qemu_command"] = command
(evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
output = bytearray()
failure = None
started = time.monotonic()
with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, (evidence / "serial.log").open("wb") as log:
    select = selectors.DefaultSelector()
    select.register(child.stdout, selectors.EVENT_READ)
    try:
        while time.monotonic() - started < 90:
            if not select.select(.1):
                if child.poll() is not None:
                    break
                continue
            chunk = os.read(child.stdout.fileno(), 65536)
            if not chunk:
                break
            output.extend(chunk)
            log.write(chunk)
            log.flush()
            if b"panicked at" in output or b"panic on cpu" in output:
                failure = "native/kernel panic"
                break
        else:
            failure = "90s CPU guest deadline"
    finally:
        if child.poll() is None:
            child.terminate()
        try:
            status = child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            status = child.wait()
        select.close()
text = output.decode(errors="replace")
markers = [
    "agx rpc: inline shapes, unordered IDs and independent replies passed",
    "agx rpc: exact1MiB private snapshot and structural decode passed; submit unsupported",
    "agx rpc: missing/type/rights/size/MBZ/shape/pager and1MiB limits passed",
    "agx rpc: exact authorized ordinary Memory, correlation, error/no-grant and failed-reply custody passed",
    "agx rpc: finite backpressure timeout and atomic retry passed",
    "agx rpc: cross-process >64KiB request survives sender alias mutation after snapshot",
    "agx rpc: BoImport carries one checked writable RAM Memory",
                    "agx rpc: native envelope PASS; no GPU/backend execution",
]
checks = {marker: marker in text for marker in markers}
checks["exit0"] = status == 0
checks["shutdown"] = "aarch64: shutdown (success)" in text
checks["no_panic"] = failure is None
checks["source_inputs_stable"] = not manifest["source_changed_during_build"] and not manifest["kernel_source_changed_during_build"]
result = {"passed": all(checks.values()), "checks": checks, "status": status,
          "failure": failure, "elapsed_seconds": time.monotonic() - started,
          "hardware_operations": 0, "gpu_backend_calls": 0}
(evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps(result, indent=2), flush=True)
raise SystemExit(0 if result["passed"] else 1)
