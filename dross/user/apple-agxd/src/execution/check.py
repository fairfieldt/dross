#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""CPU-only source, completion-policy and no_std checks for the real engine.

This compiles the production modules without creating an Engine or invoking
RTKit, DMA, UAT, syscalls or hardware. It does not prove device completion.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument("--work", type=Path, required=True)
parser.add_argument("--evidence", type=Path, required=True)
parser.add_argument("--bootstrap-reference", type=Path, required=True)
parser.add_argument("--queue-reference", type=Path, required=True)
parser.add_argument("--render-reference", type=Path, required=True)
parser.add_argument("--mesa-source", type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[5]
crate = root / "dross/user/apple-agxd"
hardware = root / "dross/user/apple-agx"
core = root / "dross/user/apple-agx-service"
work = args.work.resolve()
evidence = args.evidence.resolve()
if not work.is_relative_to(root / "target"):
    raise SystemExit("--work must be under this checkout's target/")
work.mkdir(parents=True, exist_ok=True)
evidence.mkdir(parents=True, exist_ok=False)
references = {
    args.bootstrap_reference / "workqueue.rs": "e13b31fd6fa93d2b4909024600a953bd3001710903610d2894bb311429705fd7",
    args.bootstrap_reference / "gpu.rs": "d1e24f165b4226fc15192d7c128b066ad93c6a7266c873b005d75be40315b08f",
    args.bootstrap_reference / "fw-initdata.rs": "6d340afb9650e94d137c3458828712dafda16fd038ef41a505ac11db30dd0224",
    args.queue_reference / "fw-channels.rs": "8fdcc6cadd3c8cba46250545d37b899e299c2e2c4b0d5816334cbc95521e7bf6",
    args.queue_reference / "fw-workqueue.rs": "c2de33b0a9d21556f9b53a2c029d98f3048a160b71c6d06fb4569898b2045a05",
    args.queue_reference / "queue-mod.rs": "a02f32e3bae2078596b5f4e0cc219d1eea38986f6e66e77ccfe8f04818dcdc13",
    args.queue_reference / "queue-compute.rs": "1f2fea1ff14628b69af024e7f939c6a62aebe948b6314ad48d21f679877e9dc7",
    args.render_reference / "drivers-gpu-drm-asahi-queue-render.rs": "ba26661775f7f293890e87b1f6a1aa607516b5e05c43ff778d86d117a6d6d651",
    args.render_reference / "drivers-gpu-drm-asahi-buffer.rs": "8df5752f9d6db423d13b3fc0c91cd13dee3a987434f629f34b42800af9b7bcfe",
    args.render_reference / "drivers-gpu-drm-asahi-fw-buffer.rs": "ddaca02124eec369d47561615eb73e672bb94457cf0ed2b1fadadff6f0e16416",
    args.mesa_source / "include/drm-uapi/asahi_drm.h": "69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89",
}
for path, expected in references.items():
    if sha(path) != expected:
        raise SystemExit(f"unqualified primary source: {path}")
sources = [crate / "src/execution.rs", *sorted((crate / "src/execution").glob("*")),
           crate / "src/owner.rs", crate / "src/bo.rs", crate / "src/uat.rs",
           *sorted((crate / "src/uat").glob("*.rs")), crate / "src/bootstrap.rs",
           crate / "src/submission.rs", crate / "src/submission_tests.rs",
           crate / "tools/submission-uapi-fixture.c", hardware / "tools/check-queue.py",
           *sorted((hardware / "src").rglob("*.rs")), *sorted((core / "src").glob("*.rs")),
           root / "dross/user/apple-rtkit/src/lib.rs", root / "dross/user/rt/src/sys.rs"]
sources = [path for path in dict.fromkeys(sources) if path.is_file()]
manifest = {
    "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
    "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
    "aurora": "fc0a069587a6588426d9d9a87b6ad45389ef629d",
    "sources": {str(path.relative_to(root)): sha(path) for path in sources},
    "references": {str(path.resolve()): sha(path) for path in references},
    "commands": [], "hardware_operations": 0, "engine_instances": 0,
}


def save():
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def run(name, command, environment=None, binary=None):
    with (evidence / (name + ".log")).open("w") as log:
        if binary is None:
            result = subprocess.run(command, cwd=root, env={**os.environ, **(environment or {})},
                                    stdout=log, stderr=subprocess.STDOUT)
        else:
            with binary.open("wb") as output:
                result = subprocess.run(command, cwd=root, stdout=output, stderr=log)
    manifest["commands"].append({"name": name, "command": command,
                                 "environment": environment or {}, "returncode": result.returncode})
    save()
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + ".log")).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


# Compile the unchanged version-selected DeviceControl enum and context layout.
# Erasing only pointer pointees preserves NonZeroU64, packed ABI and Option niche.
spec = importlib.util.spec_from_file_location("qualified_queue", hardware / "tools/check-queue.py")
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)
channels = (args.queue_reference / "fw-channels.rs").read_text()
begin = channels.index("#[repr(C, u32)]", channels.index("// TODO: clean up"))
start = channels.index("{", begin)
end, depth = start + 1, 1
while depth:
    depth += (channels[end] == "{") - (channels[end] == "}")
    end += 1
enum = helper.erase_pointees(helper.selected(channels[begin:end])).replace("::ver", "")
context = helper.item((args.queue_reference / "fw-workqueue.rs").read_text(), "GpuContextData")
program = '''#![allow(dead_code)]
use core::{marker::PhantomData,num::NonZeroU64};
use std::io::Write;
#[repr(C,packed(1))] struct U64(u64); #[repr(C,packed(1))] struct U32(u32);
#[repr(C,packed(1))] struct Pad<const N:usize>([u8;N]);
#[repr(C)] struct Array<const N:usize,T>([T;N]);
#[repr(C,packed(1))] struct GpuWeakPointer<T:?Sized>(NonZeroU64,PhantomData<*const T>);
const DEVICECONTROL_SZ:usize=0x3c;
''' + enum + "\n" + context + '''
fn main() {
 assert_eq!(core::mem::size_of::<GpuContextData>(),64);
 assert_eq!(core::mem::size_of::<DeviceControlMsg>(),64);
 // RecoverChannel, as apple-agx queue::recover_channel encodes it: tag 0xf, pipe at 4, queue info at 8, value at 0x10.
 let recover=DeviceControlMsg::RecoverChannel {pipe_type:2,work_queue:GpuWeakPointer(NonZeroU64::new(0xffffffa000123000).unwrap(),PhantomData),
  event_value:0x1234,__pad:Pad([0;DEVICECONTROL_SZ-0x10])};
 let r=unsafe {core::slice::from_raw_parts((&recover as *const DeviceControlMsg).cast::<u8>(),64)};
 assert_eq!(r[0..4],0xfu32.to_le_bytes());
 assert_eq!(r[4..8],2u32.to_le_bytes());
 assert_eq!(r[8..16],0xffffffa000123000u64.to_le_bytes());
 assert_eq!(r[0x10..0x14],0x1234u32.to_le_bytes());
 for (address,words) in [
  (0xffffffb000008000u64,[0xa1b23412u32,0xc3d4e556,0x78f60708]),
  (0xffffffb001004000,[0x0000ffff,0x00000100,0x02000000]),
  (0xffffffb123450000,[0x67450100,0x99887766,0xdeadbeef]),
 ] {
  let mut ctx:GpuContextData=unsafe {core::mem::zeroed()};
  let bytes=unsafe {core::slice::from_raw_parts_mut((&mut ctx as *mut GpuContextData).cast::<u8>(),64)};
  for (at,word) in [0,4,0x20].into_iter().zip(words) {bytes[at..at+4].copy_from_slice(&word.to_le_bytes());}
  let packet=DeviceControlMsg::DestroyContext {unk_4:0,ctx_23:ctx.unk_23,unk_c:U32(0),unk_10:U32(0),ctx_0:ctx.unk_0,ctx_1:ctx.unk_1,ctx_4:ctx.unk_4,
   gpu_context:Some(GpuWeakPointer(NonZeroU64::new(address).unwrap(),PhantomData)),__pad2:Pad([0;DEVICECONTROL_SZ-0x18])};
  let bytes=unsafe {core::slice::from_raw_parts((&packet as *const DeviceControlMsg).cast::<u8>(),64)};
  assert_eq!(bytes[0],0x18);
  let mut stdout=std::io::stdout().lock();stdout.write_all(&address.to_le_bytes()).unwrap();
  for word in words {stdout.write_all(&word.to_le_bytes()).unwrap();}stdout.write_all(bytes).unwrap();
 }
}
'''
source = work / "context-source.rs"
source.write_text(program)
run("primary-context-build", ["rustc", "--edition=2024", str(source), "-o", str(work / "context-source")])
context_vector = work / "context-source.bin"
run("primary-context-vector", [str(work / "context-source")], binary=context_vector)
manifest["context_vector"] = {"sha256": sha(context_vector), "bytes": context_vector.stat().st_size,
                              "compiled_projection_sha256": sha(source)}

# Submission tests also use their already-qualified actual-C UAPI fixture.
submission_vector = work / "submission-uapi.bin"
run("actual-c-build", ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I",
                       str(args.mesa_source / "include/drm-uapi"),
                       str(crate / "tools/submission-uapi-fixture.c"), "-o", str(work / "submission-fixture")])
run("actual-c-vector", [str(work / "submission-fixture")], binary=submission_vector)
manifest["submission_vector"] = {"sha256": sha(submission_vector), "bytes": submission_vector.stat().st_size}
harness = work / "harness"
(harness / "src").mkdir(parents=True, exist_ok=True)
(harness / "Cargo.toml").write_text(f'''[package]
name="apple-agx-execution-check"
version="0.1.0"
edition="2024"
[workspace]
[dependencies]
dross-abi={{path="{root / 'dross/abi'}"}}
dross-rt={{path="{root / 'dross/user/rt'}",default-features=false}}
apple-agx={{path="{hardware}"}}
apple-agx-service={{path="{core}"}}
apple-rtkit={{path="{root / 'dross/user/apple-rtkit'}"}}
sha2={{version="0.10",default-features=false}}
''')
(harness / "src/lib.rs").write_text('''#![no_std]
#![allow(dead_code,unused_imports)]
extern crate alloc;
#[cfg(test)] extern crate std;
''' + "".join(f'#[path="{crate / "src" / (name + ".rs")}"] mod {name};\n'
              for name in ["owner", "bo", "uat", "bootstrap", "submission", "execution"]))
run("lock", ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(harness / "Cargo.toml")])
common = ["--locked", "--offline", "--manifest-path", str(harness / "Cargo.toml"), "--target-dir", str(work / "cargo")]
environment = {"AGX_SUBMISSION_FIXTURE": str(submission_vector), "AGX_EXECUTION_CONTEXT_FIXTURE": str(context_vector)}
run("host-tests", ["cargo", "test", *common], environment)
run("aarch64-library", ["cargo", "check", *common, "--target", "aarch64-unknown-none", "--lib"])
run("rv64-library", ["cargo", "check", *common, "--target", "riscv64gc-unknown-none-elf", "--lib"])
rust_sources = [crate / "src/execution.rs", *sorted((crate / "src/execution").glob("*.rs"))]
run("format", ["rustfmt", "--edition", "2024", "--check", *map(str, rust_sources)])
run("diff-check", ["git", "diff", "--check", "--", *map(str, rust_sources), str(Path(__file__).resolve()), str(hardware / "src/queue.rs")])
manifest["sources_after"] = {path: sha(root / path) for path in manifest["sources"]}
manifest["references_after"] = {path: sha(Path(path)) for path in manifest["references"]}
manifest["changed_sources"] = [path for path, before in manifest["sources"].items() if manifest["sources_after"][path] != before]
manifest["changed_references"] = [path for path, before in manifest["references"].items() if manifest["references_after"][path] != before]
manifest["harness"] = {str(path.relative_to(harness)): path.read_text() for path in harness.rglob("*") if path.is_file()}
manifest["passed"] = not manifest["changed_sources"] and not manifest["changed_references"]
save()
print(json.dumps({"passed": manifest["passed"], "hardware_operations": 0, "engine_instances": 0}), flush=True)
raise SystemExit(0 if manifest["passed"] else 1)
