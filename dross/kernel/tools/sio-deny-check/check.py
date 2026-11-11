#!/usr/bin/env python3
"""CPU-only fixed SID2 engine qualification. No network, kernel or device I/O."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import time

LINUX_SHA = "cf88b2f11458f30723e8b7d9f5a0cc5fba3bfa4a2fe4d4720986702e384c23e1"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--work", type=Path, required=True)
    p.add_argument("--evidence", type=Path, required=True)
    p.add_argument("--linux-dart", type=Path, required=True)
    a = p.parse_args()
    work = a.work.resolve()
    evidence = a.evidence.resolve()
    work.mkdir(parents=True, exist_ok=False)
    evidence.mkdir(parents=True, exist_ok=False)
    here = Path(__file__).resolve().parent
    kernel = here.parent.parent
    source = kernel / "src/platform/aarch64/sio_admac_deny.rs"
    inputs = [source, here / "deny.rs", here / "a64.rs", Path(__file__).resolve(), a.linux_dart.resolve()]
    before = {str(x): digest(x) for x in inputs}
    records = []
    started = time.monotonic()
    result = {"passed": False, "scope": "CPU source engine, no native MMIO/ABI/AIC/process wrapper", "inputs": before}

    def run(name, command, expected=0, contains=None):
        begin = time.monotonic()
        c = subprocess.run([str(x) for x in command], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
        log = evidence / (name + ".log")
        log.write_bytes(c.stdout)
        records.append({"name": name, "command": [str(x) for x in command], "returncode": c.returncode,
                        "elapsed_seconds": time.monotonic() - begin, "log": str(log), "log_sha256": digest(log)})
        if c.returncode != expected or contains and contains not in c.stdout:
            raise RuntimeError("qualification command failed: " + name)
        return c

    try:
        if before[str(a.linux_dart.resolve())] != LINUX_SHA:
            raise ValueError("wrong pinned Linux DART source")
        linux = a.linux_dart.read_text()
        for exact in [".tcr_disabled = 0,", "DART_T8110_TCR_TRANSLATE_ENABLE BIT(0)",
                      "DART_T8110_TCR_BYPASS_DART      BIT(1)", "DART_T8110_TCR_BYPASS_DAPF      BIT(2)",
                      "DART_T8110_TLB_CMD_OP_FLUSH_SID 1", "DART_T8110_TCR                  0x1000",
                      "DART_T8110_ENABLE_STREAMS  0xc00", "apple_dart_attach_dev_blocked"]:
            if exact not in linux:
                raise ValueError("pinned source anchor missing: " + exact)
        run("host-build", ["rustc", "--edition=2024", "--test", here / "deny.rs", "-o", work / "deny-tests"])
        run("host-tests", [work / "deny-tests", "--test-threads=1"], contains=b"14 passed; 0 failed")
        run("a64-no-std", ["rustc", "--edition=2024", "--target", "aarch64-unknown-none", "--crate-type", "rlib", "--crate-name", "sio_admac_deny", here / "a64.rs", "-o", work / "deny.rlib"])
        original = source.read_text()
        tests = (here / "deny.rs").read_text().replace('"../../src/platform/aarch64/sio_admac_deny.rs"', '"candidate.rs"')
        controls = [
            ("enable-before-deny", "self.store(io, Store::DenySid2)?;",
             "self.store(io, Store::EnableSid2Preserving { expected: 0 })?;\nself.store(io, Store::DenySid2)?;", b"never enable inherited bypass"),
            ("omit-second-flush", "self.phase = Phase::Flush2;", "self.phase = Phase::After;", b"exact_actual46_image_has_four_stores_and_preserves_every_other_word")]
        for name, old, new, expected in controls:
            if original.count(old) != 1:
                raise ValueError("ambiguous negative control: " + name)
            control = work / name
            control.mkdir()
            (control / "candidate.rs").write_text(original.replace(old, new))
            (control / "tests.rs").write_text(tests)
            run(name + "-build", ["rustc", "--edition=2024", "--test", control / "tests.rs", "-o", control / "tests"])
            run(name + "-rejected", [control / "tests", "--test-threads=1", "--exact", "exact_actual46_image_has_four_stores_and_preserves_every_other_word"], expected=101, contains=expected)
        after = {str(x): digest(x) for x in inputs}
        if before != after:
            raise ValueError("qualification input changed")
        result.update(passed=True, host_tests=14, expected_control_failures=2, a64_no_std=True, source_after=after)
    finally:
        result.update(commands=records, elapsed_seconds=time.monotonic() - started)
        (evidence / "acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({"passed": result["passed"], "evidence": str(evidence), "commands": len(records)}))


if __name__ == "__main__":
    main()
