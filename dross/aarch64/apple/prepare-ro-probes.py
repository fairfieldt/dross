#!/usr/bin/env python3
"""Compose separately reviewed Wi-Fi DART or audio RO probes; no hardware action."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
TASK = ROOT / 'target/apple-m2/ro-probes'
BASE42 = 'b971105fb38a2f65529979d46c3ba75febfed79fbfc3d563131cd49f7b10ab38'
KERNEL8 = 'bab0f8d80867cc24b17224b8c192951b7b9e9df84b838f232a72422d81046eba'
LOW8 = '3dc3f6c1f4d0c77b7c5e204efcad1db1d7f2286b71546aaf16493bc18886cfe9'
QUALIFIED = {
    'wifi-dart': ('9f7fc754398612080a09094d13349d1f33bca5e08bea1ff1d79c9369a2caf46c',
                  '8860e54b2e86596698faea7c586c1c180f97d35e21001b8d2611b56ab98592dd'),
    'audio-transport': ('9c642a26c656fc45cb374f50ba0b2f3a7eabf983878e768e4d4450a0c7f09734',
                        'fa8dfe44a9b57adb8055679b983a1813dc1214db813b63875f72f20e0ceed73a'),
}
BASE_MODULES = ('unixd', 'fsd', 'serviced', 'unix-netd', 'apple-watchdog',
                'apple-usbd', 'apple-mtp', 'tpmtfw-j413.bin', 'rootfs.tar',
                'apple-pmgr', 'apple-pinctrl', 'apple-smc')
LOW_LINE = ('native-check apple-audio-cutoff-low-check 0 '
            '@hardware/apple-audio-cutoff-low-check=descriptor %cpu=0')


def require(test, reason):
    if not test:
        raise ValueError(reason)


def sha(path):
    digest = hashlib.sha256()
    with path.open('rb') as file:
        for data in iter(lambda: file.read(1 << 20), b''):
            digest.update(data)
    return digest.hexdigest()


def record(path):
    return {'path': str(path.resolve()), 'bytes': path.stat().st_size, 'sha256': sha(path)}


def receipt(path, expected):
    require(sha(path) == expected, f'Unqualified receipt: {path}')
    return json.loads(path.read_text())


def source_map(sources):
    for name, expected in sources.items():
        path = ROOT / name
        require(path.resolve().is_relative_to(ROOT) and path.is_file()
                and sha(path) == expected, f'Frozen source changed: {name}')


def artifact(item):
    path = Path(item['path']).resolve()
    require(path.is_relative_to(ROOT / 'target') or path.is_relative_to(ROOT / 'dross/target'),
            f'Artifact outside this active checkout: {path}')
    require(path.is_file() and path.stat().st_size == item['bytes']
            and sha(path) == item['sha256'], f'Artifact length/hash changed: {path}')
    return path


def configuration(base, probe):
    """Keep accepted base lines; substitute exactly one private probe cohort."""
    lines = []
    for line in base.splitlines():
        if line == 'channel wifiotp':
            lines.append('channel wifidart' if probe == 'wifi-dart' else 'channel audio-snapshot')
        elif probe == 'audio-transport' and line in (
                'channel pmgrwifi', 'channel smcradio', 'channel linkready'):
            continue
        elif line.startswith('start apple-otp-export ') or line == 'wait linkready 4000':
            continue
        elif line.startswith('native apple-watchdog '):
            # Zero does not feed/reconfigure the loader's external60s WDT.
            require(line.endswith('%seconds=$apple-watchdog-seconds'), 'Unexpected WDT base')
            lines.append(line.replace('%seconds=$apple-watchdog-seconds', '%seconds=0'))
        elif probe == 'audio-transport' and line.startswith('native apple-pmgr '):
            lines.append(line.replace(' @pmgrwifi=wifi', ''))
        elif probe == 'audio-transport' and line.startswith('native apple-smc '):
            suffix = (' @smcradio=radio %chip=$apple-smc-chip %board=$apple-smc-board '
                      '%radio-profile=$apple-smc-radio-profile')
            require(line.endswith(suffix), 'Unexpected SMC radio base')
            lines.append(line[:-len(suffix)])
        elif line.startswith('native-check apple-audio-cutoff-low-check '):
            require(line == LOW_LINE, 'Unexpected low-only base checker')
            lines.append(LOW_LINE)
        elif line.startswith('native apple-pcie-link '):
            require(line.endswith(' @wifiotp=snapshot'), 'Unexpected cold owner base')
            if probe == 'wifi-dart':
                lines.extend(['start apple-dart-export @wifidart=snapshot',
                              line.replace(' @wifiotp=snapshot', ' @wifidart=dart-snapshot'),
                              'wait linkready 4000'])
            else:
                lines.extend(['start apple-audio-transport-export @audio-snapshot=snapshot',
                              'native-check apple-audio-transport-ro 0 '
                              '@hardware/apple-audio-transport-ro=descriptor '
                              '@audio-snapshot=snapshot %cpu=0'])
        else:
            lines.append(line)
    text = '\n'.join(lines) + '\n'
    require(text.count(LOW_LINE) == 1 and text.count('%seconds=0') == 1, 'Low/WDT count')
    require('%writable' not in text and 'entropy.seed' not in text, 'Writable/entropy source')
    for name in ('apple-usbd', 'apple-mtp', 'apple-smc', 'apple-pmgr', 'apple-pinctrl',
                 'fsd', 'unix-netd'):
        require(text.count('native ' + name + ' ') == 1, f'Base owner count: {name}')
    low_at = text.index(LOW_LINE)
    require(text.index('start /usr/sbin/dropbear ') < low_at
            and text.index('require pmgrready ') < low_at
            and text.index('require pinctrlready ') < low_at, 'Base readiness ordering')
    if probe == 'wifi-dart':
        require(text.count('native apple-pcie-link ') == 1
                and text.count('@wifidart=') == 2
                and low_at < text.index('start apple-dart-export ')
                < text.index('native apple-pcie-link '), 'Wi-Fi probe ordering')
        require('apple-audio-transport' not in text, 'Mixed physical probes')
    else:
        require(text.count('native-check apple-audio-transport-ro ') == 1
                and text.count('@audio-snapshot=') == 2
                and low_at < text.index('start apple-audio-transport-export ')
                < text.index('native-check apple-audio-transport-ro '), 'Audio probe ordering')
        require(all(v not in text for v in ('apple-pcie-link', 'smcradio', 'pmgrwifi',
                                           'apple-dart-export', 'linkready')), 'Audio Wi-Fi authority')
    require(all(v not in text for v in ('apple-otp-export', 'wifiotp', 'apple-agxd',
                                       'rv-desktop', 'apple-dart-cpucheck')), 'Unselected runtime')
    return text


def probe_modules(probe, handoff, adoption, kernel):
    deltas = {}
    if probe == 'wifi-dart':
        require(adoption['handoff_sha256'] == QUALIFIED[probe][0]
                and adoption['verdict'].startswith('PASS_ROOT_INDEPENDENT_SOURCE_REVIEW'),
                'Wi-Fi adoption binding')
        source_map(handoff['owned_projected_sources'])
        source_map(handoff['unchanged_projected_sources'])
        for item in adoption['sources_adopted']:
            source_map({item['path']: item['after_sha256']})
        require(handoff['grants']['version'] == 5
                and handoff['protocol']['native_optional_role'] == 'dart-snapshot',
                'Wi-Fi hardware profile/role')
        names = ('apple-pcie-link', 'apple-dart-export')
        records = {name: handoff['artifacts'][name]['compact'] for name in names}
    else:
        require(adoption['handoff_sha256'] == QUALIFIED[probe][0]
                and adoption['hardware_actions'] is False, 'Audio adoption binding')
        require({item['path'] for item in adoption['paths']} == set(handoff['git_paths']),
                'Incomplete audio merge receipt')
        adopted = {item['path']: item['root_after_sha256'] for item in adoption['paths']}
        source_map(adopted)
        identity_path = Path(handoff['source_identity']['path'])
        require(sha(identity_path) == handoff['source_identity']['sha256'], 'Audio source identity')
        identity = json.loads(identity_path.read_text())
        for item in identity['qualified_projection_inputs']:
            name = item['path']
            if name in adopted:
                continue  # Exact root-adopted payload or explicit retirement hook merge above.
            actual = sha(ROOT / name)
            if actual != item['sha256']:
                require(name.startswith('dross/kernel/')
                        and kernel['sources_before'].get(name) == actual,
                        f'Unreconciled audio dependency: {name}')
                deltas[name] = {'historical': item['sha256'], 'kernel8': actual}
        names = ('apple-audio-transport-ro', 'apple-audio-transport-export')
        records = {name: handoff['native_artifacts'][name] for name in names}
    return {name: artifact(item) for name, item in records.items()}, deltas, records


def verify_bundle(data, modules, expected):
    require(len(data) >= 4096 and data[:8] == b'DROSSRV1', 'Bundle header')
    count, = struct.unpack_from('<Q', data, 8)
    require(count == len(modules) + 1 and count <= 48, 'Bundle module count')
    seen, spans, epoch = set(), [], None
    for index in range(count):
        at = 16 + index * 80
        name = data[at:at + 64].split(b'\0', 1)[0].decode('ascii')
        offset, size = struct.unpack_from('<QQ', data, at + 64)
        require(name not in seen and offset >= 4096 and offset % 4096 == 0
                and size > 0 and offset + size <= len(data), 'Bundle entry geometry')
        require(all(offset >= end or offset + size <= start for start, end in spans),
                'Overlapping bundle payloads')
        seen.add(name)
        spans.append((offset, offset + size))
        payload = data[offset:offset + size]
        if name == 'boot-epoch':
            require(payload.isdigit(), 'Boot epoch encoding')
            epoch = payload.decode('ascii')
        else:
            require(name in modules and name in expected
                    and size == expected[name]['bytes']
                    and hashlib.sha256(payload).hexdigest() == expected[name]['sha256']
                    and payload == modules[name].read_bytes(),
                    f'Packed payload differs: {name}')
    require(seen == set(modules) | {'boot-epoch'} and 'entropy.seed' not in seen,
            'Bundle has an unselected module')
    return epoch


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--probe', choices=QUALIFIED, required=True)
    for name in ('base-pack', 'kernel-handoff', 'low-checker-handoff', 'probe-handoff',
                 'probe-adoption', 'work', 'out'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    require(not work.exists() and work.is_relative_to(TASK) and work != TASK, 'New task work directory required')
    require(not out.exists() and 'results' in out.parts and 'target' not in out.parts, 'New persistent evidence directory required')
    base = receipt(args.base_pack, BASE42)
    require(base['packed_payload_readback_verified'] and base['usb_writable'] is False,
            'Actual42 read-only baseline')
    require(hashlib.sha256(base['config'].encode()).hexdigest()
            == base['source_modules']['init.conf']['sha256'], 'Accepted base config bytes')
    kernel = receipt(args.kernel_handoff, KERNEL8)
    require(kernel['passed'] and kernel['build_status']['passed']
            and not kernel['source_changes_after_build'] and not kernel['source_changes_after_smoke']
            and kernel['native_high_available'] is False and kernel['features'] == ['audit-test'],
            'Matching completed normal kernel8 required')
    source_map(kernel['sources_before'])
    low = receipt(args.low_checker_handoff, LOW8)
    require(low['passed'] and low['native_high_available'] is False
            and low['kernel_handoff_sha256'] == sha(args.kernel_handoff), 'Matching low-only checker8 required')
    source_map(low['sources'])
    handoff = receipt(args.probe_handoff, QUALIFIED[args.probe][0])
    adoption = receipt(args.probe_adoption, QUALIFIED[args.probe][1])
    qualified = {name: base['source_modules'][name] for name in BASE_MODULES}
    qualified['init'] = kernel['artifacts']['init']
    qualified['apple-audio-cutoff-low-check'] = low['artifacts']['compact']
    modules = {name: artifact(item) for name, item in qualified.items()}
    added, deltas, added_records = probe_modules(args.probe, handoff, adoption, kernel)
    modules.update(added)
    qualified.update(added_records)
    require('pcid' not in modules and not any('cpucheck' in name for name in modules), 'Fixture/generic PCI bootstrap')
    config = configuration(base['config'], args.probe)
    kernel_image = artifact(kernel['artifacts']['kernel.Image'])
    # Complete validation precedes packet creation; no missing/partial kernel receipt is fabricated.
    inputs = work / 'inputs'
    inputs.mkdir(parents=True)
    (inputs / 'init.conf').write_text(config)
    modules['init.conf'] = inputs / 'init.conf'
    module_records = {name: {'path': str(modules[name]), 'bytes': item['bytes'],
                             'sha256': item['sha256']} for name, item in qualified.items()}
    module_records['init.conf'] = record(inputs / 'init.conf')
    packer = record(ROOT / 'dross/rv64/pack.py')
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    pack(inputs / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    epoch = verify_bundle((inputs / 'desktop.bundle').read_bytes(), modules, module_records)
    shutil.copyfile(kernel_image, inputs / 'kernel.Image')
    require(sha(inputs / 'kernel.Image') == kernel['artifacts']['kernel.Image']['sha256'], 'Copied kernel readback')
    source_map(kernel['sources_before'])
    source_map(low['sources'])
    probe_modules(args.probe, handoff, adoption, kernel)
    for item in module_records.values():
        artifact(item)
    require(record(Path(packer['path'])) == packer, 'Packer source changed during composition')
    manifest = {
        'probe': args.probe, 'passed_pack_readback': True,
        'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'composer': record(Path(__file__)), 'packer': packer,
        'base_actual42_pack': record(args.base_pack),
        'kernel_handoff': record(args.kernel_handoff), 'low_checker_handoff': record(args.low_checker_handoff),
        'probe_handoff': record(args.probe_handoff), 'probe_adoption': record(args.probe_adoption),
        'config': config, 'source_modules': module_records,
        'files': {name: record(inputs / name) for name in ('kernel.Image', 'desktop.bundle', 'init.conf')},
        'packed_payload_readback_verified': True, 'include_entropy': False, 'boot_epoch': epoch,
        'kernel_successor_qualified_deltas': deltas,
        'external_watchdog_seconds_required': 60, 'watchdog_runtime_seconds': 0,
        'watchdog_policy': 'Loader/runner must arm the external60s recovery watchdog. seconds0 owner never feeds/reconfigures it. Composer performs no hardware action.',
        'usb_writable': False, 'FSD_writable': False, 'native_high_available': False,
        'GPU_or_desktop_process': False, 'camera_enabled': False,
        'hardware_actions': False, 'new_WiFi_or_audio_firmware_RF_DMA_activation': False,
        'inherited_USB_MTP_DMA_unchanged': True,
        'operation_scope': ('Inherited qualified USB/MTP/wired/readonly-filesystem recovery; '
                            'fixed low-only audio checker; ' +
                            ('existing Wi-Fi cold link/BAR/chip receipt followed by separate '
                             'bounded RO DART capture; Bluetooth remains read-only'
                             if args.probe == 'wifi-dart' else
                             'bounded RO audio transport capture without Wi-Fi cold operation')),
        'physical_admission': 'Pending root review and root-owned hardware queue; packaging is not hardware acceptance.',
    }
    out.mkdir(parents=True)
    (out / 'pack.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(inputs)


if __name__ == '__main__':
    main()
