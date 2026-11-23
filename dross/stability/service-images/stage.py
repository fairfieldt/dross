#!/usr/bin/env python3
"""Stage the native settings image check from one checkout's build products."""
import argparse
import hashlib
import ipaddress
import json
from pathlib import Path
import secrets
import shlex
import shutil
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
DROSS = REPO / "dross"
NATIVE = "x86_64-unknown-none/release"
CLIENTS = {
    "indite": ("192.168.0.66", "192.168.0.66"),
    "enlight": ("192.168.0.252", "192.168.0.252"),
    "qemu": ("10.0.2.15", "127.0.0.1"),
}


def git(*args):
    return subprocess.check_output(["git", "-C", REPO, *args], text=True).strip()


def digest(path):
    with path.open("rb") as stream:
        return dict(bytes=path.stat().st_size, sha256=hashlib.file_digest(stream, "sha256").hexdigest())


def graph(driver, guest, receiver, image_id, source, lengths):
    return f"""\
channel disk
channel fsadmin
channel fsready
channel init-programs
channel writer-view
channel programs-view
channel settingsadmin
channel settingsview
channel client-view
channel window
channel ctl
channel wire
channel datagram
channel netready
fs-shutdown data-end
broker @fsadmin=admin/files @init-programs=view/init-programs %rules/init-programs=programs:files @writer-view=view/writer %rules/writer=files:files @programs-view=view/programs %rules/programs=programs:files @settingsadmin=admin/settings @settingsview=view/settingsd %rules/settingsd=settings:files @client-view=view/client %rules/client=desktop/settings:settings
files-directory init-programs programs /oscar
initctl ctl
native ramdiskd @disk=disk %megabytes=64
native fsd @disk=block @fsadmin=services @fsready=ready @data-end=shutdown %writable=1 %format=1 %uuid=5862d141-5b42-4a65-b92c-a611988d0001 %files-root=/oscar %programs-root=/oscar %settings-root=/settings
{driver} @wire=ethernet
native unix-netd @wire=ethernet @datagram=native/datagram @netready=ready %ip={guest} %prefix=24
wait fsready 12000
wait netready 12000
service oscar-settingsd %shipped=/oscar/bin/demo/oscar-settingsd %image-time=2000 @window=window @settingsadmin=admin @settingsview=services
check-timeout 110000
native-check settings-images-check 0 @ctl=initctl @writer-view=writer-view @programs-view=programs-view @client-view=client-view @module/candidate=candidate @module/arm-candidate=arm-candidate %candidate-bytes={lengths[0]} %arm-candidate-bytes={lengths[1]} %source={source}
check-timeout 12000
native-check settings-images-check 0 @resource/system=system @datagram=network %role=observe %image-id={image_id} %receiver={receiver}
reboot
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("machine", choices=CLIENTS)
    parser.add_argument("--source", required=True, help="production source commit")
    parser.add_argument("--out", type=Path, required=True, help="fresh directory under this checkout's target/")
    parser.add_argument("--evidence", type=Path, required=True, help="fresh directory for manifests and logs")
    parser.add_argument("--receiver", help="IPv4:port for the UDP receipt")
    args = parser.parse_args()
    out, evidence = args.out.resolve(), args.evidence.resolve()
    if not out.is_relative_to(REPO / "target") or out == REPO / "target":
        parser.error("--out must be inside this checkout's top-level target/")
    source = git("rev-parse", f"{args.source}^{{commit}}")
    fixture_commit = git("rev-parse", "HEAD")
    fixture = HERE.relative_to(REPO)
    if git("diff", "--name-only", source, "--", ".", f":(exclude){fixture}"):
        parser.error("production files differ from --source")
    receiver = args.receiver or ("10.0.2.2:42667" if args.machine == "qemu" else "192.168.0.212:42667")
    address, _, port = receiver.rpartition(":")
    ipaddress.IPv4Address(address)
    if not port.isdecimal() or not 1 <= int(port) <= 65535:
        parser.error("invalid receiver port")

    guest, observed_peer = CLIENTS[args.machine]
    image_id = secrets.token_hex(16)
    sdk = DROSS / "toolchain/target/build/x86_64-unknown-dross/release"
    desktop = DROSS / "desktop/target"
    oscar = desktop / NATIVE / "oscar-settingsd"
    arm = desktop / "aarch64-unknown-none/release/oscar-settingsd"
    native = DROSS / "target" / NATIVE
    netd = DROSS / "netstack3/target/service-build" / NATIVE / "unix-netd"
    modules = {
        "fsd": native / "fsd",
        "ramdiskd": native / "ramdiskd",
        "serviced": native / "serviced",
        "oscar-settingsd": oscar,
        "unix-netd": netd,
        "settings-images-check": sdk / "settings-images-check",
    }
    if args.machine == "qemu":
        driver = "native unix-nic"
        modules["unix-nic"] = DROSS / "unix/target" / NATIVE / "unix-nic"
    else:
        driver = "service ethd serve 0000:0c:00.0"
        modules["ethd"] = sdk / "ethd"

    out.mkdir(parents=True)
    evidence.mkdir(parents=True)
    esp_modules = out / "inputs/modules"
    esp_modules.mkdir(parents=True)
    for path, binary in [(esp_modules.parent / "dross.elf", "dross"),
                         (esp_modules / "init", "init"), (esp_modules / "pcid", "pcid")]:
        path.symlink_to(native / binary)
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    strip = next(sysroot.glob("lib/rustlib/*/bin/llvm-objcopy"))
    for name, binary in [("candidate", oscar), ("arm-candidate", arm)]:
        destination = out / name
        subprocess.run([strip, "--strip-all", binary, destination], check=True)
        modules[name] = destination
    lengths = [modules[name].stat().st_size for name in ("candidate", "arm-candidate")]
    conf = out / "init.conf"
    conf.write_text(graph(driver, guest, receiver, image_id, source, lengths))
    root = out / "rootfs.tar"
    with tarfile.open(root, "w"):
        pass
    cmd = [sys.executable, str(DROSS / "stage-image.py"), "--out", str(out / "stage"),
           "--esp", str(esp_modules.parent), "--native-only", "--features", "",
           "--init-conf", str(conf), "--rootfs", str(root)]
    for name in ("selftest", "usbd", "c-api-test"):
        cmd += ["--omit-module", name]
    for name, binary in modules.items():
        cmd += ["--module", f"{name}={binary}"]
    (evidence / "command.txt").write_text(shlex.join(cmd) + "\n")
    shutil.copyfile(conf, evidence / conf.name)
    with (evidence / "stage.log").open("w") as log:
        subprocess.run(cmd, check=True, stdout=log, stderr=subprocess.STDOUT)

    manifest = out / "stage/manifest.json"
    staged = json.loads(manifest.read_text())
    for name in ("candidate", "arm-candidate"):
        if staged[name] != digest(modules[name]):
            raise RuntimeError(f"bundle staging rewrote {name}")
    shutil.copyfile(manifest, evidence / manifest.name)
    fixture_files = sorted([HERE / "Cargo.toml", HERE / "Cargo.lock", *HERE.glob("*.py"), *HERE.glob("src/*.rs")])
    (evidence / "build.json").write_text(json.dumps(dict(
        source=source, fixture_commit=fixture_commit,
        fixture={str(path.relative_to(REPO)): digest(path) for path in fixture_files},
        machine=args.machine, guest=guest, observed_peer=observed_peer, receiver=receiver, image_id=image_id,
        image=str(out / "stage/BOOTX64.EFI"), **staged["BOOTX64.EFI"],
    ), indent=2) + "\n")
    print(out / "stage/BOOTX64.EFI")


if __name__ == "__main__":
    main()
