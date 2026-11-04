#!/usr/bin/env python3
"""Run early CPU PM audits in an isolated QEMU ESP before any DMA driver starts."""
import argparse
import json
import shutil
import socket
import subprocess
import time
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--cpu", choices=("intel", "amd"), default="intel")
parser.add_argument("--smp", type=int, default=4)
parser.add_argument("--s3",action="store_true",help="enter firmware S3 and wake through QMP before DMA startup")
args = parser.parse_args()
if not 1 <= args.smp <= 64:
    parser.error("--smp must be 1..64")
repo = Path(__file__).resolve().parents[2]
workspace = repo / "dross"
out = repo / "target" / "deck-pm" / f"qemu-{'s3-' if args.s3 else ''}{args.cpu}-{args.smp}"
build = repo / "target" / "deck-pm"
out.mkdir(parents=True, exist_ok=True)
for package, target, features in (
    ("dross-boot", "x86_64-unknown-uefi", []),
    ("dross", "x86_64-unknown-none", ["--features", "unix,pm-s3-test" if args.s3 else "unix,audit-test"]),
):
    subprocess.run(
        ["cargo", "build", "-p", package, "--release", "--target", target,
         "--target-dir", str(build), *features], cwd=workspace, check=True,
    )
esp = out / "esp"
(esp / "EFI/BOOT").mkdir(parents=True, exist_ok=True)
(esp / "modules").mkdir(exist_ok=True)
shutil.copy2(build / "x86_64-unknown-uefi/release/dross-boot.efi", esp / "EFI/BOOT/BOOTX64.EFI")
shutil.copy2(build / "x86_64-unknown-none/release/dross", esp / "dross.elf")
for path in ("/opt/homebrew/share/qemu", "/usr/local/share/qemu", "/usr/share/qemu", "/usr/share/OVMF"):
    path = Path(path)
    candidates = ((path / "edk2-x86_64-code.fd", path / "edk2-i386-vars.fd"),
                  (path / "OVMF_CODE.fd", path / "OVMF_VARS.fd"))
    firmware = next(((code, var) for code, var in candidates if code.exists() and var.exists()), None)
    if firmware:
        break
else:
    raise SystemExit("OVMF firmware not found")
code, variables = firmware
shutil.copy2(variables, out / "vars.fd")
cpu = "IvyBridge,+x2apic" if args.cpu == "intel" else "EPYC,-x2apic,-fxsr-opt,-misalignsse,-osvw,-topoext,-nrip-save,-xsavec"
log = out / "serial.log"
log.unlink(missing_ok=True)
command = [
    "qemu-system-x86_64", "-machine", "q35,i8042=off", "-accel", "tcg,thread=multi",
    "-cpu", cpu, "-smp", str(args.smp), "-m", "1G",
    "-device", "intel-iommu,intremap=off",
    "-drive", f"if=pflash,format=raw,readonly=on,file={code}",
    "-drive", f"if=pflash,format=raw,file={out / 'vars.fd'}",
    "-drive", f"format=raw,file=fat:rw:{esp}",
    "-device", "isa-debug-exit,iobase=0xf4,iosize=4",
    "-serial", f"file:{log}", "-display", "none", "-no-reboot", "-net", "none",
]
qmp_path=out/"qmp.sock"
if args.s3:
    qmp_path.unlink(missing_ok=True)
    command.extend(["-qmp",f"unix:{qmp_path},server=on,wait=off"])
(out / "command.json").write_text(json.dumps(command, indent=2) + "\n")
marker = (f"pm-s3: firmware S3/wake passed with {args.smp} retained CPU contexts" if args.s3
          else f"pm: real-mode wake restored {args.smp - 1} AP contexts")
events=[]
def qmp_command(stream,name):
    stream.write((json.dumps({"execute":name})+"\n").encode())
    while True:
        message=json.loads(stream.readline())
        events.append(message)
        if "error" in message:raise RuntimeError(message)
        if "return" in message:return message["return"]
with (out / "qemu.log").open("w") as output:
    child = subprocess.Popen(command, stdout=output, stderr=output)
    passed = False
    qmp=None
    stream=None
    wake_count=0
    try:
        deadline = time.monotonic() + 55
        while time.monotonic() < deadline:
            text = log.read_text(errors="replace") if log.exists() else ""
            if marker in text:
                passed = True
                break
            if child.poll() is not None:
                break
            if args.s3:
                if qmp is None and qmp_path.exists():
                    qmp=socket.socket(socket.AF_UNIX);qmp.settimeout(1);qmp.connect(str(qmp_path))
                    stream=qmp.makefile("rwb",buffering=0)
                    events.append(json.loads(stream.readline()));qmp_command(stream,"qmp_capabilities")
                if stream is not None and wake_count==0:
                    status=qmp_command(stream,"query-status")
                    if status.get("status")=="suspended":
                        print("QEMU entered S3; issuing system_wakeup")
                        qmp_command(stream,"system_wakeup");wake_count+=1
            time.sleep(0.05)
    finally:
        if child.poll() is None:
            child.terminate()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
        if stream is not None:stream.close()
        if qmp is not None:qmp.close()
        (out/"qmp-events.json").write_text(json.dumps(events,indent=2)+"\n")
print("\n".join((log.read_text(errors="replace") if log.exists() else "").splitlines()[-20:]))
print(f"CPU PM audit {'passed' if passed else 'failed'}; artifacts: {out}")
raise SystemExit(0 if passed else 1)
