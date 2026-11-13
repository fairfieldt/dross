#!/usr/bin/env python3
"""Compare compiled policy facts with exact primary source bytes; no downloads."""
import argparse
import ast
import hashlib
import json
from pathlib import Path
import re
import subprocess

PINS = {
    "linux-dart.c": "203c72c9fa00c9948ac53a0eff0efdb78298c0c6d67e6980ecb3b0c2ac729de0",
    "linux-t8112.dtsi": "3381bd11d9da9c7bb3ee6e26cd5758c627ffb3c5809da38ad265ddb888d5b3cd",
    "linux-t8103.dtsi": "94b5eeffaccc36bf85d91012d1bf4877efa9212d490e694885a2bbb97adcabd6",
    "m1n1-dart8020.py": "128a7d4898244db775009e075c5e8e619f6d60bd09c41eeb02631d38b59e913b",
    "m1n1-dart8110.py": "a60d144fa9fcefeaa3815f6043efbe51211d1e2095e2bd2de29bc01ea85c329e",
}
DTB_SHA = "b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577"


def require(value, message):
    if not value:
        raise ValueError(message)


def primary(sources):
    texts = {}
    for name, sha in PINS.items():
        data = (sources / name).read_bytes()
        require(hashlib.sha256(data).hexdigest() == sha, "primary source hash: " + name)
        texts[name] = data.decode()
    return texts


def macro(text, name):
    expr = re.search(r"^#define\s+" + re.escape(name) + r"\s+(.+)$", text, re.M).group(1).strip()
    if m := re.fullmatch(r"BIT\((\d+)\)", expr):
        return 1 << int(m[1])
    if m := re.fullmatch(r"GENMASK\((\d+),\s*(\d+)\)", expr):
        hi, lo = map(int, m.groups())
        return ((1 << (hi - lo + 1)) - 1) << lo
    return int(expr, 0)


def linux(text, family):
    old = family == "t8103"
    prefix = "DART_T8020_" if old else "DART_T8110_"
    m = lambda name: macro(text, prefix + name)
    hw = re.search(r"apple_dart_hw_" + family + r" = \{(.*?)\n\};", text, re.S)[1]
    count = int(re.search(r"\.ttbr_count = (\d+)", hw)[1])
    require(('DART_T8020' if old else 'DART_T8110') in hw, "family selection")
    return dict(tcr=m("TCR"), translate=m("TCR_TRANSLATE_ENABLE"),
                bypass=m("TCR_BYPASS_DAPF") | m("TCR_BYPASS_DART"),
                ttbr=m("TTBR"), ttbr_count=count, ttbr_valid=m("TTBR_VALID"),
                address_shift=m("TTBR_SHIFT"), field_shift=m("TTBR_ADDR_FIELD_SHIFT"),
                flush=m("STREAM_COMMAND" if old else "TLB_CMD"),
                flush_sid2=m("STREAM_COMMAND_INVALIDATE") if old else m("TLB_CMD_OP_FLUSH_SID") << 8 | 2,
                busy=m("STREAM_COMMAND_BUSY" if old else "TLB_CMD_BUSY"),
                select=[[m("STREAM_SELECT"), 4]] if old else [])


def python_classes(text):
    # Parse, never import/execute the hardware tooling or its dependencies.
    return {n.name: {a.targets[0].id: a.value for a in n.body
                     if isinstance(a, ast.Assign) and isinstance(a.targets[0], ast.Name)}
            for n in ast.parse(text).body if isinstance(n, ast.ClassDef)}


def m1n1(text, family, facts):
    old = family == "t8103"
    classes = python_classes(text)
    literal = lambda cls, key: ast.literal_eval(classes[cls][key])
    require(1 << literal("R_TCR", "TRANSLATE_ENABLE") == facts["translate"], "m1n1 translate")
    require((1 << literal("R_TCR", "BYPASS_DART") | 1 << literal("R_TCR", "BYPASS_DAPF")) == facts["bypass"], "m1n1 bypass")
    require(1 << literal("R_TTBR", "VALID") == facts["ttbr_valid"], "m1n1 valid")
    require(literal("R_TTBR", "ADDR")[1] == facts["field_shift"], "m1n1 TTBR field")
    busy = literal("R_STREAM_COMMAND" if old else "R_TLB_OP", "BUSY")
    require(1 << busy == facts["busy"], "m1n1 busy")
    regs = classes["DART8020Regs" if old else "DART8110Regs"]
    for key, wanted in [("TCR", facts["tcr"]), ("TTBR", facts["ttbr"]),
                        ("STREAM_COMMAND" if old else "TLB_OP", facts["flush"])]:
        node = regs[key]
        while isinstance(node, ast.Tuple):
            node = node.elts[0]
        if isinstance(node, ast.Call):
            node = node.args[0]
        require(ast.literal_eval(node) == wanted, "m1n1 offset " + key)
    if old:
        require(1 << literal("R_STREAM_COMMAND", "INVALIDATE") == facts["flush_sid2"], "m1n1 invalidate")
    else:
        require(literal("R_TLB_OP", "OP") == (10, 8) and literal("R_TLB_OP", "STREAM") == (7, 0), "m1n1 SID flush encoding")
        require(literal("R_TCR", "FOUR_LEVELS") == 3, "m1n1 separate four-level bit")


def sio(text):
    return re.search(r"iommu@235004000\s*\{(.*?)\n\s*\};", text, re.S)[1]


def check(sources, layout_binary, dtb, repo):
    texts = primary(sources)
    compiled = json.loads(subprocess.check_output([str(layout_binary.resolve())], text=True))
    for family, filename in [("t8103", "m1n1-dart8020.py"), ("t8110", "m1n1-dart8110.py")]:
        facts = linux(texts["linux-dart.c"], family)
        require(compiled[family] == facts, "compiled policy differs from pinned Linux " + family)
        m1n1(texts[filename], family, facts)
    for soc, family in [("t8103", "t8103"), ("t8112", "t8110")]:
        block = sio(texts["linux-" + soc + ".dtsi"])
        require('compatible = "apple,' + family + '-dart"' in block, "pinned SIO IP family")
        require('0x35004000' in block, "pinned SIO physical extent")
    require(hashlib.sha256(dtb.read_bytes()).hexdigest() == DTB_SHA, "retained DTB hash")
    retained = subprocess.check_output(["dtc", "-I", "dtb", "-O", "dts", str(dtb)], stderr=subprocess.DEVNULL, text=True)
    block = sio(retained)
    require('compatible = "apple,t8110-dart"' in block and '0x35004000' in block, "actual retained SIO binding")
    # No change to native graph/ABI/grants can quietly turn intents into authority.
    for path in (repo / "dross/kernel/src").rglob("*.rs"):
        if path.name == "sio_empty_policy.rs":
            continue
        require("sio_empty_policy" not in path.read_text(), "unexpected native policy import: " + str(path))
    abi = (repo / "dross/abi/src/sio_admac_deny.rs").read_text()
    require(re.findall(r"pub const (CLAIM|ADVANCE|QUERY): u64 = (\d+);", abi) == [("CLAIM", "0"), ("ADVANCE", "1"), ("QUERY", "2")], "deny-only ABI")
    return dict(status="pass", primary_sha256=PINS, retained_dtb_sha256=DTB_SHA,
                compiled_layouts=compiled, model_native_adapter=False, model_actual_allocation=False,
                actual_hardware=False, roots=1, root_bytes=16384, backing_bytes=0, leaves=0)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sources", type=Path, required=True)
    parser.add_argument("--layout-binary", type=Path, required=True)
    parser.add_argument("--dtb", type=Path, required=True)
    parser.add_argument("--repo", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(check(args.sources, args.layout_binary, args.dtb, args.repo), indent=2))
