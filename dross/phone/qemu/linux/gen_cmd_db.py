#!/usr/bin/env python3
"""Writes an invented cmd-db for the Linux cross-check on sdm845-lite.

Usage: gen_cmd_db.py LINUX_TREE phone/fixtures/sdm845-oneplus-fajita-dross.dtb OUTPUT

On a phone AOP firmware leaves this table at 0x85fe0000. No real one has been read, so
every address, level and BCM value here is invented, and only self-consistent. It lets
Linux's RPMh clients probe. It says nothing about the phone's resources, and the table
should be replaced with the phone's own as soon as one has been dumped.

The names are the ones Linux asks for, taken from its drivers and the tree.
"""
import pathlib
import re
import struct
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import gen_nomap  # noqa: E402

MAGIC = bytes([0xdb, 0x30, 0x03, 0x0c])
HEADER_SIZE = 8 + 8 * 16 + 8
ENTRY_SIZE = 24
ARC, VRM, BCM = 3, 4, 5
LEVELS = [16, 48, 64, 128, 192, 256, 320, 336, 384, 416]
REGION_SIZE = 0x20000


def find(linux, path, pattern):
    return re.findall(pattern, (linux / path).read_text())


def regulators(tree):
    """Names as qcom-rpmh-regulator.c builds them: ldoa1, smpa3, bobb1."""
    names = []
    soc = gen_nomap.child(tree, "soc")
    rsc = next(c for c in soc["children"] if c["name"].startswith("rsc@179c0000"))
    for node in rsc["children"]:
        if not node["name"].startswith("regulators-"):
            continue
        pmic = node["props"]["qcom,pmic-id"].rstrip(b"\0").decode()
        for reg in node["children"]:
            match = re.fullmatch(r"(smps|ldo|bob|vs)(\d*)", reg["name"])
            if match:
                kind = {"smps": "smp"}.get(match[1], match[1])
                names.append(f"{kind}{pmic}{match[2] or 1}")
    return names


def build(linux, tree):
    arcs = (find(linux, "drivers/pmdomain/qcom/rpmhpd.c", r'res_name = "([^"]+)"') +
            find(linux, "drivers/clk/qcom/clk-rpmh.c", r'DEFINE_CLK_RPMH_ARC\(\w+, "([^"]+)"'))
    vrms = (find(linux, "drivers/clk/qcom/clk-rpmh.c", r'DEFINE_CLK_RPMH_VRM\(\w+, \w*, "([^"]+)"') +
            regulators(tree))
    bcms = (find(linux, "drivers/interconnect/qcom/sdm845.c",
                 r'struct qcom_icc_bcm \w+ = \{\s*\.name = "([^"]+)"') +
            find(linux, "drivers/clk/qcom/clk-rpmh.c", r'DEFINE_CLK_RPMH_BCM\(\w+, "([^"]+)"'))
    arc_aux = b"".join(struct.pack("<H", level) for level in LEVELS)

    slaves = []
    for slave, names, stride in ((ARC, arcs, 0x10), (VRM, vrms, 0x100), (BCM, bcms, 4)):
        entries = []
        for index, name in enumerate(sorted(set(names))):
            if len(name) > 8:
                raise ValueError(f"{name} doesn't fit a cmd-db id")
            aux = b""
            if slave == ARC:
                aux = arc_aux
            elif slave == BCM:
                # struct bcm_db: unit, width, vcd. Linux's voter handles VCDs up to 9.
                aux = struct.pack("<IHBB", 1000, 4, index % 10, 0)
            entries.append((name, (slave << 16) | (index * stride), aux))
        slaves.append((slave, entries))

    # All entry tables first, then all auxiliary data, each slave's offsets relative to data[].
    rsc_hdrs, tables, datas = [], b"", b""
    total_entries = sum(len(entries) for _, entries in slaves)
    for slave, entries in slaves:
        header_offset = len(tables)
        data_offset = total_entries * ENTRY_SIZE + len(datas)
        local = b""
        for name, addr, aux in entries:
            tables += struct.pack("<8s2IIHH", name.encode(), 0, 0, addr, len(aux), len(local))
            local += aux
        datas += local
        rsc_hdrs.append(struct.pack("<8H", slave, header_offset, data_offset, len(entries),
                                    0x0100, 0, 0, 0))
    rsc_hdrs += [bytes(16)] * (8 - len(rsc_hdrs))
    blob = struct.pack("<I4s", 1, MAGIC) + b"".join(rsc_hdrs) + bytes(8) + tables + datas
    if len(blob) > REGION_SIZE:
        raise ValueError("cmd-db doesn't fit its region")
    return blob, {slave: [e[0] for e in entries] for slave, entries in slaves}


def main():
    linux, dtb, output = pathlib.Path(sys.argv[1]), sys.argv[2], pathlib.Path(sys.argv[3])
    blob, names = build(linux, gen_nomap.load_tree(dtb))
    output.write_bytes(blob)
    print(f"{output}: {len(blob)} bytes, {len(names[ARC])} ARC, {len(names[VRM])} VRM, "
          f"{len(names[BCM])} BCM. Every value is invented.")


if __name__ == "__main__":
    main()
