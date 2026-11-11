#!/usr/bin/env python3
"""CPU/source and actual HVF8 checks for init's unsupported AGX drain guard.

The owner module is a labelled CPU-only fixture, never apple-agxd's executor.
No real GPU, MMIO, DMA, firmware or private stop acknowledgement is used.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import subprocess
import sys
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument("--work", type=Path, required=True)
parser.add_argument("--evidence", type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
crate = root / "dross/user/init"
work = args.work.resolve()
if not work.is_relative_to(root / "target"):
    raise SystemExit("--work must be under this checkout's target/")
work.mkdir(parents=True, exist_ok=True)
evidence = args.evidence.resolve()
evidence.mkdir(parents=True, exist_ok=False)
sources = sorted({p for name in ["kernel", "abi", "bootinfo", "pmm", "acpi", "user/init", "user/rt"]
                  for p in (root / "dross" / name).rglob("*") if p.is_file() and "target" not in p.parts
                  and (p.suffix in [".rs", ".py", ".ld", ".S", ".s"] or p.name == "Cargo.toml")}
                 | {root / "dross/Cargo.lock", root / "dross/aarch64/test-desktop-drain.py",
                    root / "dross/desktop/native/src/bin/oscar-draincheck.rs"})
main = (crate / "src/main.rs").read_text()
segments = {
    "existing_managed_drain_loop": (
        '        for kind in ["oscar-launcher", "oscar-session", "trashcan", "gpud"]',
        '        println!("graphics shutdown: native applications, display and GPU drained");',
        "9ee27ab121215a54f031f9e9e645c723942f8a3bb600edb0c0efc462774861df"),
    "existing_managed_native_launch": (
        '            if let Some((owner, _)) = owner {', '            Some(process)',
        "7ac8c7158c39669fe9c53d0ef77ef3e53e06d13beffb6c5132bf0a67508395bf"),
}
preserved = {}
for name, (first, last, expected) in segments.items():
    at = main.index(first)
    actual = hashlib.sha256(main[at:main.index(last, at)].encode()).hexdigest()
    if actual != expected:
        raise SystemExit("existing managed graphics source changed: " + name)
    preserved[name] = actual
manifest = {
    "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
    "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    "sources": {str(p.relative_to(root)): sha(p) for p in sources},
    "preserved_managed_graphics": preserved, "commands": [], "guests": [],
    "gpu_operations": 0, "real_agx_owner_launches": 0,
}


def save():
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def run(name, command, environment=None):
    environment = environment or {}
    with (evidence / (name + ".log")).open("w") as log:
        result = subprocess.run(command, cwd=root / "dross", env={**os.environ, **environment},
                                stdout=log, stderr=subprocess.STDOUT)
    manifest["commands"].append({"name": name, "command": command,
                                 "environment": environment, "returncode": result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-12000:], flush=True)
        raise SystemExit(result.returncode)


harness = work / "harness"
(harness / "src").mkdir(parents=True, exist_ok=True)
(work / "inputs").mkdir(exist_ok=True)
(harness / "Cargo.toml").write_text(f'''[package]
name="init-graphics-drain-check"
version="0.1.0"
edition="2024"
autobins=false
[workspace]
[dependencies]
dross-rt={{path="{root / 'dross/user/rt'}"}}
[[bin]]
name="graphics-owner-fixture"
path="{crate / 'fixtures/graphics_owner.rs'}"
test=false
bench=false
[profile.release]
panic="abort"
debug=0
''')
(harness / "src/lib.rs").write_text(f'''#![no_std]
#![allow(dead_code)]
#[path="{crate / 'src/graphics.rs'}"] mod graphics;
''')
(harness / "build.rs").write_text(f'''fn main() {{
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("none") {{
        println!("cargo:rustc-link-arg-bins=-T{root / 'dross/user/user.ld'}");
    }}
}}
''')
run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"),
          "--target-dir", str(work / "cargo")]
run("host-classification", ["cargo", "test", *common, "--lib"])
run("fixture-build", ["cargo", "build", *common, "--release", "--target", "aarch64-unknown-none",
                      "--bin", "graphics-owner-fixture"])
production = ["--locked", "--offline", "--manifest-path", str(root / "dross/Cargo.toml"),
              "--target-dir", str(work / "cargo")]
run("init-build", ["cargo", "build", *production, "--release", "--config", "profile.release.debug=0",
                   "--target", "aarch64-unknown-none", "-p", "init"])
run("init-rv64", ["cargo", "check", *production, "--target", "riscv64gc-unknown-none-elf", "-p", "init"])
init = work / "inputs/init.elf"
fixture = work / "inputs/graphics-owner.elf"
for name, source, target in [
    ("init", work / "cargo/aarch64-unknown-none/release/init", init),
    ("fixture", work / "cargo/aarch64-unknown-none/release/graphics-owner-fixture", fixture),
]:
    run(name + "-module", ["python3", str(root / "dross/rv64/module.py"), str(source), str(target)])
run("kernel-build", ["cargo", "build", *production, "--release", "--config", "profile.release.debug=0",
                     "--target", "aarch64-unknown-none-softfloat", "-p", "dross"],
    {"DROSS_A64_INIT": str(init)})
image = work / "inputs/guard.Image"
run("kernel-image", ["python3", str(root / "dross/aarch64/image.py"),
                     str(work / "cargo/aarch64-unknown-none-softfloat/release/dross"), str(image)])
manifest["native_inputs"] = {str(p.relative_to(work)): {"bytes": p.stat().st_size, "sha256": sha(p)}
                             for p in [init, fixture, image]}
sys.path.insert(0, str(root / "dross/rv64"))
from pack import pack


def guest(name, config, negative, departed=False):
    directory = work / name
    directory.mkdir(exist_ok=False)
    conf = directory / "init.conf"
    conf.write_text(config)
    (evidence / (name + "-init.conf")).write_text(config)
    modules = directory / "modules"
    pack(modules, [("init", init), ("apple-agxd", fixture), ("init.conf", conf)])
    command = ["qemu-system-aarch64", "-machine", "virt,gic-version=3", "-accel", "hvf", "-cpu", "host",
               "-smp", "8", "-m", "2G", "-kernel", str(image), "-initrd", str(modules),
               "-nographic", "-monitor", "none", "-no-reboot", "-nic", "none"]
    output = bytearray()
    refusal = "graphics shutdown: apple-agxd has no owner-stop proof; custody retained until reset"
    heartbeat = "init owner fixture: still alive without owner-stop ACK"
    started = time.monotonic()
    observed_running = False
    status = None
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child, (evidence / (name + "-serial.log")).open("wb") as log:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        try:
            while time.monotonic() - started < 15:
                if selector.select(.05):
                    chunk = os.read(child.stdout.fileno(), 65536)
                    if chunk:
                        output.extend(chunk)
                        log.write(chunk)
                        log.flush()
                text = output.decode(errors="replace")
                if any(marker in text for marker in ["panicked at", "panic on cpu", "panic:", "fixture: FAILED"]):
                    break
                if negative and refusal in text:
                    if departed or text.rfind(heartbeat) > text.index(refusal):
                        observed_running = child.poll() is None
                        break
                if child.poll() is not None:
                    break
            if not negative:
                status = child.wait(timeout=3)
            elif observed_running:
                # The init/owner guest remains alive; the host ends only this
                # CPU fixture after retaining the refusal/liveness evidence.
                time.sleep(.2)
                observed_running = child.poll() is None
        finally:
            if child.poll() is None:
                child.terminate()
            try:
                status = child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                child.kill()
                status = child.wait()
            selector.close()
    text = output.decode(errors="replace")
    checks = {
        "cpu_fixture_no_control_or_gpu_authority": "CPU-only, no control or GPU authority" in text,
        "no_panic_or_fixture_failure": not any(marker in text for marker in ["panicked at", "panic on cpu", "panic:", "fixture: FAILED"]),
    }
    if negative:
        checks.update(
            process_custody="graphics owner: apple-agxd serving without stop proof; Process custody retained" in text,
            missing_proof_refused=refusal in text,
            no_drain_claim="native applications, display and GPU drained" not in text,
            no_system_exit="system: exit requested" not in text,
            guest_still_running=observed_running,
        )
        if departed:
            checks.update(exit0="apple-agxd exited with Ok(0)" in text,
                          no_stop_ack="exit0 without owner-stop ACK" in text)
        else:
            checks["owner_alive_after_refusal"] = refusal in text and text.rfind(heartbeat) > text.index(refusal)
    else:
        checks.update(non_serve_not_retained=refusal not in text and "Process custody retained" not in text,
                      exit0="apple-agxd exited with Ok(0)" in text,
                      normal_shutdown="aarch64: shutdown (success)" in text and status == 0)
    result = {"name": name, "command": command, "config": config, "bundle_sha256": sha(modules),
              "checks": checks, "passed": all(checks.values()), "host_status_after_observation": status,
              "elapsed_seconds": time.monotonic() - started}
    manifest["guests"].append(result)
    save()
    print(name, json.dumps(result), flush=True)
    if not result["passed"]:
        print(text[-16000:], flush=True)
        raise SystemExit(1)


guest("serving-owner", "native apple-agxd %mode=serve %fixture=alive\nsleep 200\nreboot\n", True)
guest("departed-owner", "native-check apple-agxd 0 %mode=serve %fixture=exit\nreboot\n", True, departed=True)
guest("non-serve-probe", "native-check apple-agxd 0 %mode=memory-check %fixture=exit\nreboot\n", False)
run("format", ["rustfmt", "--edition", "2024", "--config", "skip_children=true", "--check",
               str(crate / "src/graphics.rs"), str(crate / "fixtures/graphics_owner.rs")])
run("diff-check", ["git", "diff", "--check", "--", str(crate)])
manifest["harness"] = {str(p.relative_to(harness)): p.read_text() for p in harness.rglob("*") if p.is_file()}
manifest["sources_after"] = {p: sha(root / p) for p in manifest["sources"]}
manifest["changed_sources"] = [p for p, before in manifest["sources"].items() if manifest["sources_after"][p] != before]
manifest["passed"] = not manifest["changed_sources"] and all(g["passed"] for g in manifest["guests"])
save()
print(json.dumps({"passed": manifest["passed"], "gpu_operations": 0, "real_agx_owner_launches": 0}), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
