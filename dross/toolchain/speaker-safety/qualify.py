#!/usr/bin/env python3
"""Qualify pinned model inputs, host behavior and the actual native CPU carrier."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser()
    for name in ["source", "sdk", "work", "evidence", "kernel", "init"]:
        parser.add_argument("--" + name, required=True, type=Path)
    args = parser.parse_args()
    crate = Path(__file__).resolve().parent
    root = crate.parents[2]
    work, evidence = args.work.resolve(), args.evidence.resolve()
    if not work.is_relative_to(root / "target"):
        parser.error("--work must be in this checkout's target/")
    if "results" not in evidence.parts or "target" in evidence.parts:
        parser.error("--evidence must be persistent results outside target/")
    work.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=False)
    source, sdk = args.source.resolve(), args.sdk.resolve()
    inputs = [*sorted(crate.rglob("*.rs")),
              *sorted((root / "dross/user/audiod/src").rglob("*.rs")),
              *sorted((root / "dross/user/apple-audio/src").rglob("*.rs")),
              root / "dross/user/apple-audio/Cargo.toml",
              root / "dross/user/audiod/Cargo.toml", crate / "prepare.py",
              crate / "qualify.py", crate / "Cargo.toml", crate / "Cargo.lock",
              crate / "upstream.json", crate / "LICENSE"]
    inputs = [p for p in inputs if "target" not in p.parts]
    before = {str(p.relative_to(root)): sha(p) for p in inputs}
    report = {"sources": before, "commands": [], "hardware_operations": 0,
              "sdk_preparation": False}

    def save():
        (evidence / "manifest.json").write_text(json.dumps(report, indent=2) + "\n")

    def run(name, command, environment=None, timeout=None):
        env = environment or {}
        started = time.monotonic()
        try:
            with (evidence / (name + ".log")).open("w") as log:
                result = subprocess.run(command, cwd=root, env={**os.environ, **env},
                                        stdout=log, stderr=subprocess.STDOUT,
                                        timeout=timeout)
            code = result.returncode
        except subprocess.TimeoutExpired:
            code = "timeout"
        report["commands"].append({"name": name, "command": command, "env": env,
                                   "returncode": code,
                                   "elapsed_s": time.monotonic() - started})
        save()
        print(name, code, flush=True)
        if code != 0:
            print((evidence / (name + ".log")).read_text()[-10000:], flush=True)
            raise SystemExit(1)

    run("source", ["python3", str(crate / "prepare.py"), "--source", str(source),
                   "--out", str(work / "source-qualified")])
    report["upstream"] = json.loads(
        (work / "source-qualified/upstream-qualification.json").read_text())
    env = {"DROSS_SPEAKERSAFETYD_SOURCE": str(source)}
    common = ["--locked", "--offline", "--manifest-path", str(crate / "Cargo.toml")]
    run("host-tests", ["cargo", "test", *common, "--lib",
                      "--target", "aarch64-apple-darwin",
                      "--target-dir", str(work / "model-cargo")], env)
    native_env = {**env, "RUSTC_BOOTSTRAP": "1",
                  "__CARGO_TESTS_ONLY_SRC_ROOT": str(sdk / "rust/library"),
                  "RUSTFLAGS": '--check-cfg=cfg(target_os,values("dross")) '
                               "-C link-arg=-T" + str(root / "dross/user/user.ld")}
    run("native-build", ["cargo", "build", *common, "--release",
                         "--target-dir", str(work / "model-native"),
                         "--target", str(sdk / "aarch64-unknown-dross.json"),
                         "-Zjson-target-spec", "-Zbuild-std=std,panic_abort",
                         "-Zbuild-std-features=compiler-builtins-mem", "-j4"],
        native_env)
    sys.path.insert(0, str(root / "dross/rv64"))
    sys.dont_write_bytecode = True
    from module import compact
    from pack import pack
    cpu = work / "cpu"
    cpu.mkdir(exist_ok=True)
    app = work / "model-native/aarch64-unknown-dross/release/dross-speaker-model"
    image, init = args.kernel.resolve(), args.init.resolve()
    report["native_inputs"] = {str(p): sha(p) for p in [app, image, init]}
    modules = []
    for name, path in [("init", init), ("dross-speaker-model", app)]:
        output = cpu / name
        output.write_bytes(compact(path.read_bytes()))
        modules.append((name, output))
    configuration = cpu / "init.conf"
    configuration.write_text("native-check dross-speaker-model 0\nreboot\n")
    modules.append(("init.conf", configuration))
    run("kernel-image", ["python3", "dross/aarch64/image.py", str(image),
                         str(cpu / "kernel.Image")])
    pack(cpu / "modules.bundle", modules, include_entropy=False)
    command = ["qemu-system-aarch64", "-machine", "virt,gic-version=3",
               "-accel", "hvf", "-cpu", "host", "-smp", "4", "-m", "512M",
               "-kernel", str(cpu / "kernel.Image"),
               "-initrd", str(cpu / "modules.bundle"),
               "-nographic", "-monitor", "none", "-no-reboot", "-nic", "none"]
    report["guest_files"] = {str(p): sha(p) for p in
                             [cpu / "kernel.Image", cpu / "modules.bundle"]}
    report["guest_capabilities"] = "native init/System only; no audio/network/GPU device"
    run("native-cpu", command, timeout=90)
    serial = (evidence / "native-cpu.log").read_text()
    checks = {
        "actual_upstream_model": "Asahi J413 model: warm start, V/I heat, linked gains, cooling, malformed-block latch PASS; synthetic feedback only" in serial,
        "model_and_guard": "Native speaker boundary: actual Asahi model +owner guard, stamped decision, readback/timer gate and expiry PASS; synthetic observations only" in serial,
        "feedback_ipc": "Audio feedback IPC: private channel, immutable RAM copy, RO and derived write denial, correlated Asahi decision, disconnect PASS; modeled timing only" in serial,
        "child_exit0": "dross-speaker-model exited with Ok(0)" in serial,
        "init_pass": "init: all checks passed" in serial,
        "clean_shutdown": "system: exit requested by init with code 0" in serial
                          and "aarch64: shutdown (success)" in serial,
        "no_panic": "panicked" not in serial,
    }
    report["checks"] = checks
    report["changed_sources"] = [p for p, expected in before.items()
                                 if sha(root / p) != expected]
    report["passed"] = all(checks.values()) and not report["changed_sources"]
    save()
    print(json.dumps({"passed": report["passed"], "checks": checks}), flush=True)
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
