#!/usr/bin/env python3
"""Read the Deck's Linux hardware descriptions without detaching any drivers.

Run on SteamOS: sudo python3 - < collect-hardware.py > hardware.json
Binary fields use base64. No PCI config/MMIO/debugfs register access is performed.
"""
import base64
import json
import platform
from pathlib import Path
import subprocess


def read(path, binary=False):
    try:
        with Path(path).open("rb") as source:
            data = source.read((1 << 20) + 1)
        if len(data) > 1 << 20:
            return {"error": "file exceeds capture bound"}
        return {"base64": base64.b64encode(data).decode()} if binary else data.decode().strip()
    except (OSError, UnicodeError) as error:
        return {"error": str(error)}


def capture():
    matches = [p for p in Path("/sys/bus/pci/devices").iterdir()
               if read(p / "vendor") == "0x1002" and read(p / "device") == "0x163f"]
    if len(matches) != 1:
        raise SystemExit("Expected exactly one Van Gogh GPU; refusing a different machine")
    gpu = matches[0]
    result = {"uname": platform.uname()._asdict(), "pci_address": gpu.name,
              "cmdline": read("/proc/cmdline"), "gpu": {}, "usb": {}, "acpi": {}}
    cpu = subprocess.run(["lscpu", "--json"], capture_output=True, text=True, check=False)
    result["cpu"] = json.loads(cpu.stdout) if cpu.returncode == 0 else {"error": cpu.stderr.strip()}
    result["dmi"] = {key: read(Path("/sys/class/dmi/id") / key)
                     for key in ("sys_vendor", "product_name", "board_name", "bios_version", "bios_date")}
    for key in ("vendor", "device", "revision", "subsystem_vendor", "subsystem_device", "resource"):
        result["gpu"][key] = read(gpu / key)
    # The cached firmware blob and discovery attributes, never amdgpu_regs or a BAR.
    for card in (gpu / "drm").glob("card[0-9]*"):
        if not card.name[4:].isdigit():
            continue
        debug = Path("/sys/kernel/debug/dri") / card.name[4:]
        result["gpu"]["discovery"] = read(debug / "amdgpu_discovery", binary=True)
        result["gpu"]["vbios"] = read(debug / "amdgpu_vbios", binary=True)
        result["gpu"]["firmware"] = read(debug / "amdgpu_firmware_info")
    entries = {}
    for instance in (gpu / "ip_discovery/die").glob("*/*/*"):
        if not all(part.isdigit() for part in instance.parts[-3:]):
            continue
        entries["/".join(instance.parts[-3:])] = {
            key: read(instance / key) for key in
            ("hw_id", "num_instance", "major", "minor", "revision", "harvest", "num_base_addresses", "base_addr")}
    result["gpu"]["ip_discovery"] = entries
    for usb in Path("/sys/bus/usb/devices").iterdir():
        if not (usb / "idVendor").exists():
            continue
        result["usb"][usb.name] = {
            key: read(usb / key) for key in
            ("idVendor", "idProduct", "manufacturer", "product", "bNumConfigurations",
             "bConfigurationValue", "speed", "maxchild")}
        result["usb"][usb.name]["descriptors"] = read(usb / "descriptors", binary=True)
    for name in ("IVRS", "HPET", "FACP", "WDAT", "VFCT"):
        result["acpi"][name] = read(Path("/sys/firmware/acpi/tables") / name, binary=True)
    return result


if __name__ == "__main__":
    print(json.dumps(capture(), indent=2))
