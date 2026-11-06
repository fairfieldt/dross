#!/usr/bin/env python3
"""Edits the fajita tree for the Linux cross-check on sdm845-lite. Needs fdtput.

Usage: make_dtb.py phone/fixtures/sdm845-oneplus-fajita-dross.dtb OUTPUT

Turns off what has no model, so Linux's view is the GIC, timer, GENI console, GCC, TLMM,
PDC, RSC and scanout. Anything else here would only exercise the catch-all's zeros. The
list follows the emulation note, plus what the first boots showed no driver could use.
"""
import pathlib
import shutil
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import gen_nomap  # noqa: E402

DISABLE = (
    # SMMUs: consumers go on without them when these are off.
    "arm,mmu-500", "qcom,adreno-smmu", "qcom,sdm845-smmu-",
    # GPU, display, video, camera, and their clock controllers.
    "qcom,adreno", "qcom,sdm845-mdss", "qcom,sdm845-gpucc", "qcom,sdm845-dispcc",
    "qcom,sdm845-videocc", "qcom,sdm845-camcc", "qcom,sdm845-camss", "qcom,sdm845-venus",
    # Remote processors and what talks to them.
    "qcom,sdm845-adsp-pas", "qcom,sdm845-cdsp-pas", "qcom,sdm845-slpi-pas", "qcom,sdm845-mss-pil",
    "qcom,sdm845-ipa", "qcom,wcn3990-wifi", "qcom,sdm845-aoss-qmp", "qcom,glink-smem", "qcom,smp2p",
    "qcom,smsm", "qcom,fastrpc",
    # CoreSight and other debug blocks.
    "arm,coresight-", "qcom,coresight-", "arm,primecell", "qcom,sdm845-dcc", "qcom,sdm845-rpmh-stats",
    # Storage, USB and PCIe. Their PHYs have only ready-bit stubs planned.
    "qcom,sdm845-ufshc", "qcom,sdm845-qmp-", "qcom,sdm845-qusb2-phy", "qcom,sdm845-dwc3", "qcom,dwc3",
    "qcom,pcie-sdm845",
    # PMIC, sound and DMA, all on the do-not-build list or needing the SMMU.
    "qcom,spmi-pmic-arb", "qcom,sdm845-sndcard", "qcom,slim-ngd", "qcom,bam-v", "qcom,sdm845-gpi-dma",
    "qcom,sdm845-lpasscc", "qcom,sdm845-lpass",
    # The other serial engines, leaving uart9.
    "qcom,geni-i2c", "qcom,geni-spi", "qcom,geni-uart",
    # Power management firmware owns these.
    "qcom,sdm845-llcc", "qcom,sdm845-bwmon", "qcom,sdm845-cpu-bwmon", "qcom,sdm845-tsens",
    "qcom,sdm845-cpufreq-hw", "qcom,cpufreq-hw", "qcom,osm-l3", "qcom,sdm845-osm-l3",
)
# These stay reserved, so Linux keeps off them, but no driver may bind and read them.
UNBIND = ("qcom,smem", "qcom,rmtfs-mem")
# QEMU's PSCI has no extended power states, so the cluster domain never appears and the
# RSC, and everything behind it, would wait for it forever.
DROP_POWER_DOMAIN = ("qcom,rpmh-rsc",)


def walk(node, path=""):
    yield path or "/", node
    for child in node["children"]:
        yield from walk(child, f"{path}/{child['name']}")


def main():
    source, output = sys.argv[1], pathlib.Path(sys.argv[2])
    shutil.copyfile(source, output)
    disabled, unbound, dropped = [], [], []
    for path, node in walk(gen_nomap.load_tree(source)):
        names = node["props"].get("compatible", b"").decode().split("\0")
        if any(name.startswith(DISABLE) for name in names if name):
            disabled.append(path)
        if any(name in UNBIND for name in names):
            unbound.append(path)
        if any(name in DROP_POWER_DOMAIN for name in names):
            dropped.append(path)
    for path in disabled:
        subprocess.run(["fdtput", "-t", "s", str(output), path, "status", "disabled"], check=True)
    for path in unbound:
        subprocess.run(["fdtput", "-d", str(output), path, "compatible"], check=True)
    for path in dropped:
        subprocess.run(["fdtput", "-d", str(output), path, "power-domains"], check=True)
    print(f"{output}: disabled {len(disabled)} nodes, unbound {' '.join(unbound)}, "
          f"no power domain on {' '.join(dropped)}")


if __name__ == "__main__":
    main()
