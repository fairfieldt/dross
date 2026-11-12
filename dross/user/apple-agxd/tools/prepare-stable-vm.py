#!/usr/bin/env python3
"""Build the stable-live-VM probe module from this checkout; never load hardware.

The packet is a module plus one init fragment, not a kernel/boot bundle. Root
must assemble it with independently checked platform/kernel inputs. Only the
packet remains under --work; consumed Cargo output is removed. Logs persist.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys

sys.dont_write_bytecode = True

ROOT = Path(__file__).resolve().parents[4]
FRAGMENT = "native apple-agxd @hardware/apple-agx=hardware %mode=client-vm-check\n"


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def elf(data):
    if len(data) < 64 or data[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<HH", data, 16) != (2, 183):
        raise ValueError("expected static AArch64 ELF executable")
    entry, phoff = struct.unpack_from("<QQ", data, 24)
    width, count = struct.unpack_from("<HH", data, 54)
    if width != 56 or not count or phoff + width * count > len(data):
        raise ValueError("invalid program headers")
    loads = []
    for i in range(count):
        kind, flags, offset, address, _, size, memory, _ = struct.unpack_from("<IIQQQQQQ", data, phoff + i * width)
        if kind in (2, 3):
            raise ValueError("dynamic/interpreted module refused")
        if kind == 1:
            if size > memory or offset + size > len(data) or address + memory > 1 << 64 or flags & 3 == 3:
                raise ValueError("invalid or writable/executable load")
            loads.append((flags, address, size, memory))
    if not any(flags & 1 and address <= entry < address + size for flags, address, size, _ in loads):
        raise ValueError("entry outside executable file-backed load")
    return {"entry": entry, "load_segments": loads, "static_aarch64": True}


def sources():
    paths = {ROOT / "dross/Cargo.toml", ROOT / "dross/Cargo.lock", ROOT / "dross/.cargo/config.toml",
             ROOT / "dross/rv64/module.py", Path(__file__).resolve()}
    for name in ("abi", "user/rt", "user/apple-agxd", "user/apple-agx", "user/apple-agx-service", "user/apple-rtkit"):
        paths.update(p for p in (ROOT / "dross" / name).rglob("*")
                     if p.is_file() and "target" not in p.parts and p.suffix in (".rs", ".toml", ".ld"))
    return {str(p.relative_to(ROOT)): sha(p) for p in sorted(paths)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    work, evidence = args.work.resolve(), args.evidence.resolve()
    if not work.is_relative_to(ROOT / "target") or work.exists():
        parser.error("--work must be a new directory under this checkout target/")
    if evidence.exists() or "results" not in evidence.parts or "target" in evidence.parts:
        parser.error("--evidence must be a new persistent results directory")
    work.mkdir(parents=True)
    evidence.mkdir(parents=True)
    before = sources()
    manifest = {"source_head": subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip(),
                "sources_before": before, "hardware_operations": 0, "commands": [],
                "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
                "scope": "module only; no kernel, firmware capsule, boot bundle, stop or reset qualification",
                "passed": False}
    cargo = work / "cargo"
    packet = work / "packet"
    try:
        command = ["cargo", "build", "--locked", "--offline", "--release", "--manifest-path", str(ROOT / "dross/Cargo.toml"),
                   "-p", "apple-agxd", "--bin", "apple-agxd", "--target", "aarch64-unknown-none", "--target-dir", str(cargo)]
        with (evidence / "build.log").open("w") as log:
            result = subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT,
                                    env={**os.environ, "CARGO_INCREMENTAL": "0"})
        manifest["commands"].append({"command": command, "returncode": result.returncode,
                                     "environment": {"CARGO_INCREMENTAL": "0"}})
        if result.returncode:
            raise RuntimeError("owner build failed; see build.log")
        original = (cargo / "aarch64-unknown-none/release/apple-agxd").read_bytes()
        manifest["original_elf"] = elf(original)
        spec = importlib.util.spec_from_file_location("native_module", ROOT / "dross/rv64/module.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        data = bytes(module.compact(original))
        manifest["compacted_elf"] = elf(data)
        if sources() != before:
            raise RuntimeError("source changed during build")
        packet.mkdir()
        (packet / "apple-agxd.elf").write_bytes(data)
        (packet / "init.conf.fragment").write_text(FRAGMENT)
        manifest["artifacts"] = {p.name: {"path": str(p), "bytes": p.stat().st_size, "sha256": sha(p)}
                                 for p in sorted(packet.iterdir())}
        manifest["passed"] = True
    except Exception as error:
        manifest["error"] = str(error)
    finally:
        manifest["sources_after"] = sources()
        manifest["source_changes"] = [name for name in before if manifest["sources_after"].get(name) != before[name]]
        manifest["passed"] = manifest["passed"] and not manifest["source_changes"]
        if cargo.exists():
            shutil.rmtree(cargo)
        manifest["cleanup"] = {"consumed_cargo_removed": not cargo.exists(),
                               "packet_retained_for": "Root native qualification" if manifest["passed"] else None}
        (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(json.dumps({"passed": manifest["passed"], "packet": str(packet), "evidence": str(evidence)}))
    return 0 if manifest["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
