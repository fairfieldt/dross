#!/usr/bin/env python3
"""CPU-only compare actual Rust actions/layout with a compiled pinned C macro fixture."""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess

ROOT = pathlib.Path(__file__).resolve().parents[5]
SOURCE_SHA = '215a0d4d7042bab30b769f2877d3905582d25fc9991e56382a510f3eb134453c'
PCI_REGS_SHA = '51d2a1344da2a56e913e9d69b3b5d90eaaf4fb0bf96e672a5674ea819182c69b'
PCI_PROBE_SHA = '419e622d10da74aa0975d91c15ac6b38d9290e2322345306bc64da1a43599188'


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['source', 'pci-regs', 'pci-probe', 'work', 'out', 'dtb', 'extended']:
        parser.add_argument('--' + name, type=pathlib.Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    if not work.is_relative_to(ROOT / 'target'):
        parser.error('--work must be under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be NEW persistent results outside target/')
    if sha(args.source) != SOURCE_SHA:
        parser.error('source must be the exact fc0a0695 pcie-apple.c')
    if sha(args.pci_regs) != PCI_REGS_SHA or sha(args.pci_probe) != PCI_PROBE_SHA:
        parser.error('PCI definitions and bus-write source must be the exact fc0a0695 files')
    probe = re.sub(r'\s+', '', args.pci_probe.read_text())
    assert ('buses=(buses&PCI_SEC_LATENCY_TIMER_MASK)|'
            'FIELD_PREP(PCI_PRIMARY_BUS_MASK,child->primary)|'
            'FIELD_PREP(PCI_SECONDARY_BUS_MASK,child->busn_res.start)|'
            'FIELD_PREP(PCI_SUBORDINATE_BUS_MASK,child->busn_res.end);') in probe
    assert 'pci_write_config_dword(dev,PCI_PRIMARY_BUS,buses);' in probe
    source = args.source.read_text()
    compact = re.sub(r'\s+', '', source)
    hw = compact.split('staticconststructhw_infot8103_hw={', 1)[1].split('};', 1)[0]
    assert '.phy_lane_ctl=PHY_LANE_CTL,' in hw and '.port_refclk=PORT_REFCLK,' in hw
    assert '{.compatible="apple,pcie",.data=&t8103_hw},' in compact
    assert '.compatible="apple,t8112-pcie",' not in compact
    assert all(name not in hw for name in ['retain_clocks', 'pwren_off_ms', 'pwren_on_ms', 'refbuf_off', 'pipe_rst', 'adopt_link'])
    refclk = compact.split('staticintapple_pcie_setup_refclk(', 1)[1].split('staticu32port_rid2sid_offset', 1)[0]
    markers = [
        'rmw_set(PHY_LANE_CTL_CFGACC,', 'rmw_set(PHY_LANE_CFG_REFCLK0REQ,',
        'stat&PHY_LANE_CFG_REFCLK0ACK,100,50000)', 'rmw_set(PHY_LANE_CFG_REFCLK1REQ,',
        'stat&PHY_LANE_CFG_REFCLK1ACK,100,50000)', 'rmw_clear(PHY_LANE_CTL_CFGACC,',
        'rmw_set(PHY_LANE_CFG_REFCLKEN,', 'rmw_set(PORT_REFCLK_EN,',
    ]
    positions = [refclk.index(m) for m in markers]
    assert positions == sorted(positions)
    setup = compact.split('staticintapple_pcie_setup_link(', 1)[1].split('/*DesignWareportlogic', 1)[0]
    assert 'msleep(pcie->hw->pwren_on_ms?:100)' in setup
    assert 'msleep(100)' in setup and 'stat&PORT_STATUS_READY,100,250000)' in setup
    assert 'staticintlink_up_timeout=500;' in compact
    assert 'apple_pcie_port_writel(port,PORT_LTSSMCTL_START,PORT_LTSSMCTL);' in compact
    names = ['CORE_PHY_DEFAULT_BASE', 'PHY_LANE_CFG', 'PHY_LANE_CTL',
             'PHY_LANE_CTL_CFGACC', 'PHY_LANE_CFG_REFCLK0REQ', 'PHY_LANE_CFG_REFCLK1REQ',
             'PHY_LANE_CFG_REFCLKEN', 'PORT_APPCLK', 'PORT_APPCLK_EN', 'PORT_APPCLK_CGDIS',
             'PORT_REFCLK', 'PORT_REFCLK_EN', 'PORT_REFCLK_CGDIS', 'PORT_PERST',
             'PORT_PERST_OFF', 'PORT_LTSSMCTL', 'PORT_LTSSMCTL_START',
             'PORT_MSICFG', 'PORT_RID2SID', 'PORT_RID2SID_VALID']
    defines = ['#define BIT(n) (UINT32_C(1) << (n))']
    for name in names:
        found = re.findall(r'^#define\s+' + name + r'(?:\([^\n]*?\))?\s+[^\n]+', source, re.M)
        assert len(found) == 1, (name, found)
        defines.append(found[0])
    defines.extend(['#define SOURCE_ACK_US 50000', '#define SOURCE_READY_US 250000',
                    '#define SOURCE_LINK_MS 500', '#define SOURCE_POLL_US 100',
                    '#define SOURCE_HOLD_MS 100', '#define SOURCE_CONFIG_MS 100'])
    work.mkdir(parents=True, exist_ok=True)
    out.mkdir(parents=True, exist_ok=False)
    header = work / 'pcie-selected.h'
    header.write_text('\n'.join(defines) + '\n')
    pci_names = ['PCI_PRIMARY_BUS', 'PCI_SECONDARY_BUS', 'PCI_SUBORDINATE_BUS',
                 'PCI_SEC_LATENCY_TIMER', 'PCI_PRIMARY_BUS_MASK', 'PCI_SECONDARY_BUS_MASK',
                 'PCI_SUBORDINATE_BUS_MASK', 'PCI_SEC_LATENCY_TIMER_MASK']
    pci_defines = []
    for name in pci_names:
        found = re.findall(r'^#define\s+' + name + r'\s+[^\n]+', args.pci_regs.read_text(), re.M)
        assert len(found) == 1, (name, found)
        pci_defines.append(found[0])
    pci_header = work / 'pci-selected.h'
    pci_header.write_text('\n'.join(pci_defines) + '\n')
    here = pathlib.Path(__file__).resolve().parent
    compile_cmd = ['cc', '-std=c11', '-O2', '-Wall', '-Wextra', '-Werror', '-I', str(work),
                   str(here / 'actions.c'), '-o', str(work / 'actions')]
    subprocess.run(compile_cmd, check=True)
    c = subprocess.check_output([str(work / 'actions')])
    rust_cmd = ['cargo', 'run', '--locked', '--offline', '--manifest-path', str(here / 'Cargo.toml'),
                '--target-dir', str(work / 'cargo'), '--', str(args.dtb.resolve()), str(args.extended.resolve())]
    rust = subprocess.run(rust_cmd, capture_output=True)
    (out / 'rust-build.log').write_bytes(rust.stderr)
    (out / 'c-actions.txt').write_bytes(c)
    (out / 'rust-actions.txt').write_bytes(rust.stdout)
    rust.check_returncode()
    assert c == rust.stdout, 'compiled upstream-macro C differs from production Rust actions'
    (out / 'result.json').write_text(json.dumps({
        'source_sha256': SOURCE_SHA, 'pci_regs_sha256': PCI_REGS_SHA,
        'pci_probe_sha256': PCI_PROBE_SHA, 'compile_command': compile_cmd, 'rust_command': rust_cmd,
        'c_fixture_sha256': sha(here / 'actions.c'), 'selected_defines_sha256': sha(header),
        'dtb_sha256': sha(args.dtb), 'extended_fixture_sha256': sha(args.extended),
        'compiled_action_vectors': 33, 'compiled_phy_and_timing_vectors': 2,
        'compiled_readback_masks': 11,
        'compiled_bus_assignment_vectors': 4, 'standard_bus_write_source_checked': True,
        'compiled_readonly_audit_vector': 1,
        'selected_pci_defines_sha256': sha(pci_header),
        'kernel_layout_valid_forms': 2, 'malformed_layouts': 12,
        'source_operation_order_checked': True, 'c_equals_actual_rust': True,
        'hardware_access': False,
    }, indent=2) + '\n')
    print('PASS pinned-source actions, timing, PHY geometry and kernel capsule layout (CPU only)')


if __name__ == '__main__':
    main()
