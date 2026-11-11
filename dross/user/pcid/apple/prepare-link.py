#!/usr/bin/env python3
"""Compose the reviewed chip-register or private OTP gate from frozen inputs."""
import argparse
import hashlib
import json
import pathlib
import shutil
import struct
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[4]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def artifact(item):
    path = pathlib.Path(item['path']).resolve()
    assert path.is_relative_to(ROOT / 'target'), path
    assert path.is_file() and sha(path) == item['sha256'], path
    assert path.stat().st_size == item['bytes'], path
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['work', 'out', 'kernel-handoff', 'radio-adoption', 'carrier-handoff', 'base-conf']:
        parser.add_argument('--' + name, type=pathlib.Path, required=True)
    parser.add_argument('--low-checker-handoff', type=pathlib.Path)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    if not work.is_relative_to(ROOT / 'target'):
        parser.error('--work must be under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be NEW persistent results outside target/')
    kernel = json.loads(args.kernel_handoff.read_text())
    assert kernel['passed'] and not kernel['source_changes_after_build'] and not kernel['source_changes_after_smoke']
    assert all(sha(ROOT / name) == value for name, value in kernel['sources_before'].items())
    radio = json.loads(args.radio_adoption.read_text())
    assert radio['all_qualified_sources_match'] and radio['independent_review']
    carrier = json.loads(args.carrier_handoff.read_text())
    assert all(sha(ROOT / name) == value for name, value in carrier['owned_sources'].items())
    deltas = {name: {'qualified': value, 'current': sha(ROOT / name)}
              for name, value in carrier['consumed_sources'].items() if sha(ROOT / name) != value}
    assert not deltas, deltas
    discovery = 'composition' in carrier
    if discovery:
        assert carrier['composition']['new_module'] == 'apple-otp-export'
        assert carrier['composition']['exporter_native_roles'] == ['snapshot']
        assert carrier['composition']['private_file'] == '/tmp/dross-wifi-otp/wifi-otp.snapshot'
        assert carrier['kernel']['version'] == 4 and not carrier['kernel']['new_grants']
        assert all(item['passed'] for item in carrier['checks'].values())
    base = ROOT / 'dross/target/apple-m2-desktop'
    baseline = json.loads((base / 'manifest.json').read_text())
    names = ['unixd', 'fsd', 'serviced', 'unix-netd', 'apple-watchdog', 'apple-usbd',
             'apple-mtp', 'tpmtfw-j413.bin', 'rootfs.tar']
    modules = {name: base / 'modules' / name for name in names}
    modules['tpmtfw-j413.bin'] = ROOT / 'target/apple-m2/fw-validated/tpmtfw-j413.bin'
    for name, path in modules.items():
        assert sha(path) == baseline['modules'][name]['sha256'], name
    for name in ['init', 'apple-pmgr', 'apple-pinctrl']:
        modules[name] = artifact(kernel['artifacts'][name])
    modules['apple-smc'] = artifact(radio['modules']['apple-smc'])
    if discovery:
        modules['apple-pcie-link'] = artifact(carrier['artifacts']['apple-pcie-link']['compact'])
        modules['apple-otp-export'] = artifact(carrier['artifacts']['apple-otp-export']['compact'])
        assert 'pcid' not in modules  # init must not append a generic PCI bootstrap handle.
    else:
        modules['apple-pcie-link'] = artifact(carrier['artifacts']['compact'])
    kernel_image = artifact(kernel['artifacts']['kernel.Image'])
    low = json.loads(args.low_checker_handoff.read_text()) if args.low_checker_handoff else None
    if low:
        assert low['passed'] and low['native_high_available'] is False
        assert low['kernel_handoff_sha256'] == sha(args.kernel_handoff)
        assert all(sha(ROOT / name) == value for name, value in low['sources'].items())
        modules['apple-audio-cutoff-low-check'] = artifact(low['artifacts']['compact'])
    lines = ['channel pmgrwifi', 'channel pmgrobserve', 'channel pmgrready',
             'channel pinctrlreset', 'channel pinctrlready', 'channel smcradio', 'channel linkready']
    if discovery:
        lines.append('channel wifiotp')
    for line in args.base_conf.read_text().splitlines():
        if line in ['channel agx', 'channel launch'] or line.startswith(('native apple-agxd ', 'native-check ')):
            continue
        if line.startswith('native apple-smc '):
            line += ' @smcradio=radio %chip=$apple-smc-chip %board=$apple-smc-board %radio-profile=$apple-smc-radio-profile'
        if line.startswith('check /bin/busybox '):
            if discovery:
                lines.append('start apple-otp-export @wifiotp=snapshot')
            lines.extend([
                'native apple-pmgr @hardware/apple-pmgr=hardware @pmgrwifi=wifi @pmgrobserve=observe @pmgrready=ready',
                'require pmgrready 5000 7265616479',
                'native apple-pinctrl @hardware/apple-pinctrl=hardware @pmgrobserve=power @pinctrlreset=reset @pinctrlready=ready',
                'require pinctrlready 5000 7265616479',
                *(['native-check apple-audio-cutoff-low-check 0 @hardware/apple-audio-cutoff-low-check=descriptor %cpu=0'] if low else []),
                'native apple-pcie-link @hardware/apple-pcie-link=hardware @pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio @linkready=ready'
                + (' @wifiotp=snapshot' if discovery else ''),
                # A retained failure must never ask init for normal teardown.
                'wait linkready 4000',
            ])
        lines.append(line)
    config = '\n'.join(lines) + '\n'
    for name in ['apple-smc', 'apple-pmgr', 'apple-pinctrl', 'apple-pcie-link']:
        assert config.count('native ' + name + ' ') == 1
    assert config.index('start /usr/sbin/dropbear ') < config.index('native apple-pcie-link ')
    assert 'agx' not in config and '%writable=1' not in config
    assert 'require linkready' not in config and 'native-check apple-pcie-link' not in config
    if discovery:
        assert config.count('start apple-otp-export @wifiotp=snapshot') == 1
        assert config.index('start apple-otp-export ') < config.index('native apple-pcie-link ')
        assert config.count('@wifiotp=snapshot') == 2
    inputs = work / 'inputs'
    inputs.mkdir(parents=True, exist_ok=False)
    conf = inputs / 'init.conf'
    conf.write_text(config)
    modules['init.conf'] = conf
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    pack(inputs / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    packed = (inputs / 'desktop.bundle').read_bytes()
    assert packed[:8] == b'DROSSRV1'
    count = struct.unpack_from('<Q', packed, 8)[0]
    assert count == len(modules) + 1  # Loader supplies fresh entropy.
    seen = set()
    for index in range(count):
        at = 16 + index * 80
        name = packed[at:at + 64].split(b'\0', 1)[0].decode('ascii')
        offset, size = struct.unpack_from('<QQ', packed, at + 64)
        assert name not in seen and offset >= 4096 and offset % 4096 == 0
        assert size and offset + size <= len(packed)
        seen.add(name)
        if name != 'boot-epoch':
            assert packed[offset:offset + size] == modules[name].read_bytes(), name
    assert seen == set(modules) | {'boot-epoch'}
    shutil.copyfile(kernel_image, inputs / 'kernel.Image')
    record = {
        'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'kernel_handoff_sha256': sha(args.kernel_handoff),
        'radio_adoption_sha256': sha(args.radio_adoption),
        'carrier_handoff_sha256': sha(args.carrier_handoff),
        'low_checker_handoff_sha256': sha(args.low_checker_handoff) if low else None,
        'carrier_reference_delta': deltas,
        'source_accounting': 'All frozen carrier references and kernel sources match current bytes',
        'base_manifest_sha256': sha(base / 'manifest.json'), 'base_conf_sha256': sha(args.base_conf),
        'config': config, 'discovery': discovery, 'packed_payload_readback_verified': True,
        'packer_sha256': sha(pathlib.Path(__file__)),
        'source_modules': {name: {'path': str(path), 'sha256': sha(path), 'bytes': path.stat().st_size}
                           for name, path in modules.items()},
        'files': {name: {'sha256': sha(inputs / name), 'bytes': (inputs / name).stat().st_size}
                  for name in ['kernel.Image', 'desktop.bundle', 'init.conf']},
        'operation_scope': ('Wi-Fi/BT cold link and bus0/1/1, exact fresh64KiB/16MiB BAR sizing/restore, fixed BAR/window assignment and ChipCommon selection, root/Wi-Fi MSE-only halfword stores, chip-ID load; qualified USB/MTP baseline unchanged'
                            + ('; bounded contextual EROM and conditional exact368 OTP halfword loads with selector restoration/final group audit, private RAM-file export before decoding' if discovery else '')),
        'root_ecam_write_offsets': [0x04, 0x18, 0x20, 0x24], 'root_bus_numbers': [0, 1, 1],
        'wifi_bar_sizing_offsets': [0x10, 0x14, 0x18, 0x1c], 'wifi_bar_restore_exact': True,
        'wifi_ecam_write_offsets': [0x04, 0x10, 0x14, 0x18, 0x1c, 0x80],
        'command_write_width_bits': 16, 'root_wifi_command_final': 2,
        'wifi_bar0_bus': 0xc1000000, 'wifi_bar2_bus': 0xc0000000,
        'wifi_bar0_cpu_read_only_page': [0x6c1000000, 4096],
        'wifi_bar0_read_offsets': ([0, 0xfc, 'contextual EROM words', 'validated GCI OTP halfwords'] if discovery else [0]),
        'root_memory_window': 0xc100c000, 'root_disabled_prefetch_window': 0x0001fff1,
        'wifi_chipcommon_selector': 0x18000000,
        'bluetooth_endpoint_ecam_read_only': True, 'wifi_bt_dma_or_irq_grants': False,
        'wifi_bt_bus_master_or_msi_enable': False, 'wifi_bar_assignment': True,
        'wifi_bt_rf_or_firmware_start': False,
        'usb_writable': False, 'watchdog_runtime_seconds': 0,
        'mutation_failure_retention': 'nonblocking readiness wait, then resident until external watchdog reset',
    }
    out.mkdir(parents=True, exist_ok=False)
    (out / 'pack.json').write_text(json.dumps(record, indent=2) + '\n')
    print(inputs)


if __name__ == '__main__':
    main()
