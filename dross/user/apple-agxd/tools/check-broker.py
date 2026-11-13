#!/usr/bin/env python3
"""Qualify native broker routing in CPU-only host and AArch64 HVF8 fixtures."""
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
core = root / "dross/user/apple-agx-service"
sources = [crate / "src/broker.rs", crate / "src/broker_tests.rs", crate / "src/diagnostics.rs", crate / "src/service.rs",
           crate / "src/service_tests.rs", crate / "src/rpc.rs", crate / "tests/broker_native.rs",
           crate / "tests/broker_backend.rs", crate / "tests/rpc_native.rs", Path(__file__).resolve(),
           *sorted((core / "src").glob("*.rs")), root / "dross/user/rt/src/owned.rs",
           root / "dross/user/rt/src/sys.rs"]
kernel_sources = sorted(set(path for directory in ["kernel", "abi", "bootinfo", "pmm", "user/rt"]
                             for path in (root / "dross" / directory).rglob("*")
                             if path.is_file() and path.suffix in [".rs", ".S", ".s", ".ld", ".toml"])
                        | {root / "dross/Cargo.lock"})
manifest = {
    "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
    "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    "sources": {str(path.relative_to(root)): sha(path) for path in sources},
    "kernel_sources": {str(path.relative_to(root)): sha(path) for path in kernel_sources},
    "commands": [], "guests": [], "hardware_operations": 0, "native_gpu_backend": False,
}
(harness / "Cargo.toml").write_text(f'''[package]
name="apple-agx-broker-check"
version="0.1.0"
edition="2024"
[workspace]
[features]
native-fixture=["dross-rt/runtime"]
[dependencies]
dross-abi={{path="{root / 'dross/abi'}"}}
dross-rt={{path="{root / 'dross/user/rt'}",default-features=false}}
apple-agx-service={{path="{core}"}}
[[bin]]
name="broker-native"
path="{crate / 'tests/broker_native.rs'}"
required-features=["native-fixture"]
test=false
bench=false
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
#[path="{crate / 'src/service.rs'}"]
mod service;
#[path="{crate / 'src/broker.rs'}"]
mod broker;
''')
(harness / "build.rs").write_text(f'''fn main() {{
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("none") {{
        println!("cargo:rustc-link-arg-bins=-T{root / 'dross/user/user.ld'}");
    }}
}}
''')


def save():
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def run(name, command, environment=None):
    environment = environment or {}
    with (evidence / (name + ".log")).open("w") as log:
        result = subprocess.run(command, cwd=root / "dross", env={**os.environ, **environment},
                                stdout=log, stderr=subprocess.STDOUT)
    manifest["commands"].append({"name": name, "command": command, "environment": environment,
                                 "returncode": result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


def guest(name, image, markers):
    command = ["qemu-system-aarch64", "-machine", "virt,gic-version=3", "-accel", "hvf", "-cpu", "host",
               "-smp", "8", "-m", "4G", "-kernel", str(image), "-nographic", "-monitor", "none", "-no-reboot", "-nic", "none"]
    output = bytearray()
    failure = None
    started = time.monotonic()
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, (evidence / (name + "-serial.log")).open("wb") as log:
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
    checks = {marker: marker in text for marker in markers}
    checks.update(exit0=status == 0, shutdown="aarch64: shutdown (success)" in text, no_panic=failure is None)
    result = {"name": name, "command": command, "passed": all(checks.values()), "checks": checks,
              "status": status, "failure": failure, "elapsed_seconds": time.monotonic() - started}
    manifest["guests"].append(result)
    save()
    print(name, json.dumps(result), flush=True)
    if not result["passed"]:
        print(text[-16000:], flush=True)
        raise SystemExit(1)


run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"), "--target-dir", str(work / "cargo")]
run("host-tests", ["cargo", "test", *common])
run("core-tests", ["cargo", "test", "--locked", "--offline", "--manifest-path", str(core / "Cargo.toml"), "--target-dir", str(work / "cargo")])
run("aarch64-library", ["cargo", "check", *common, "--target", "aarch64-unknown-none", "--lib"])
run("rv64-library", ["cargo", "check", *common, "--target", "riscv64gc-unknown-none-elf", "--lib"])
manifest["inputs"] = {}
for name, markers in [
    ("broker-native", ["agx broker: actual bootstrap type/rights and operational admission passed",
                       "agx broker: endpoint arrivals and closure wake the owner",
                       "agx broker: fresh realms, DUP alias, unordered IDs, deferred waits and >64KiB snapshot passed",
                       "agx broker: per-realm lookup grants exact ordinary Memory only; aliases survive owner release",
                       "agx broker: native reply backpressure permits independent progress; failed reply retains custody",
                       "agx broker: failed CONNECT, role isolation and unknown-create quarantine require explicit proof",
                       "agx broker: native CPU fixture PASS; no DMA/GPU/firmware execution"]),
    ("rpc-native", ["agx rpc: inline shapes, unordered IDs and independent replies passed",
                    "agx rpc: exact1MiB private snapshot and structural decode passed; submit unsupported",
                    "agx rpc: missing/type/rights/size/MBZ/shape/pager and1MiB limits passed",
                    "agx rpc: exact authorized ordinary Memory, correlation, error/no-grant and failed-reply custody passed",
                    "agx rpc: finite backpressure timeout and atomic retry passed",
                    "agx rpc: cross-process >64KiB request survives sender alias mutation after snapshot",
                    "agx rpc: BoImport carries one checked writable RAM Memory",
                    "agx rpc: native envelope PASS; no GPU/backend execution"]),
]:
    run(name + "-build", ["cargo", "build", *common, "--release", "--target", "aarch64-unknown-none", "--features", "native-fixture", "--bin", name])
    fixture = work / ("inputs/" + name + ".elf")
    run(name + "-module", ["python3", str(root / "dross/rv64/module.py"), str(work / ("cargo/aarch64-unknown-none/release/" + name)), str(fixture)])
    run(name + "-kernel", ["cargo", "build", "--locked", "--offline", "--manifest-path", str(root / "dross/Cargo.toml"),
                           "--target-dir", str(work / "cargo"), "--release", "--config", "profile.release.debug=0",
                           "--target", "aarch64-unknown-none-softfloat", "-p", "dross", "--features", "audit-test"],
        {"DROSS_A64_INIT": str(fixture)})
    image = work / ("inputs/" + name + ".Image")
    run(name + "-image", ["python3", str(root / "dross/aarch64/image.py"), str(work / "cargo/aarch64-unknown-none-softfloat/release/dross"), str(image)])
    manifest["inputs"].update({str(path.relative_to(work)): sha(path) for path in [fixture, image]})
    guest(name, image, markers)
run("format", ["rustfmt", "--edition", "2024", "--check", str(crate / "src/broker.rs"), str(crate / "src/broker_tests.rs"),
               str(crate / "src/rpc.rs"), str(crate / "tests/broker_backend.rs"), str(crate / "tests/broker_native.rs")])
run("diff-check", ["git", "diff", "--check", "--", str(crate / "src/broker.rs"), str(crate / "src/broker_tests.rs"),
                   str(crate / "src/rpc.rs"), str(crate / "tests/broker_backend.rs"), str(crate / "tests/broker_native.rs"), str(Path(__file__).resolve())])
for key in ["sources", "kernel_sources"]:
    after = {path: sha(root / path) for path in manifest[key]}
    manifest[key + "_after_build"] = after
    manifest[key + "_changed_during_build"] = [path for path, before in manifest[key].items() if after[path] != before]
manifest["harness"] = {str(path.relative_to(harness)): path.read_text() for path in harness.rglob("*") if path.is_file()}
manifest["passed"] = not manifest["sources_changed_during_build"] and not manifest["kernel_sources_changed_during_build"]
save()
print(json.dumps({"passed": manifest["passed"], "hardware_operations": 0, "native_gpu_backend": False}, indent=2), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
