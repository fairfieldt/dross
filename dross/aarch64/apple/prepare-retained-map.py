#!/usr/bin/env python3
"""Compose the reviewed fixed-profile6 mapping-only packet; no hardware action."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(subprocess.check_output(['git', '-C', str(Path(__file__).resolve().parent),
                                    'rev-parse', '--show-toplevel'], text=True).strip())
TASK = ROOT / 'target/apple-m2/wifi-retained-map'
ADOPTED = '365f9a444b894e7cd7fcd85b28c5b4c6e1a064ac'
COMMON = '25fa3be25855da7704da0776e66aa54dcd0463d4122d1c4714f6a9b4bc53d2e0'
BASE42 = 'b971105fb38a2f65529979d46c3ba75febfed79fbfc3d563131cd49f7b10ab38'
KERNEL8 = 'bab0f8d80867cc24b17224b8c192951b7b9e9df84b838f232a72422d81046eba'
KERNEL9 = '206bd45cf05e81dd89644e484426a153c8a24e5e9b7f8e6a3ed3724725852201'
LOW8 = '3dc3f6c1f4d0c77b7c5e204efcad1db1d7f2286b71546aaf16493bc18886cfe9'
CARRIER = '910a4d6a41105017be3c755fee7550fb0fee69ca742f29b35e68508244b60f4a'
KERNEL_PROPOSAL = '6cef4cf537da5aee6c47e847b155c2f94a44618f61a32a25fc3b3d786361bce2'
KERNEL_EXTRA_COVERAGE = {
    'dross/aarch64/run.py': 'a3f3595ac9e8463a33e2133ebc5a5379ad46f4498b2d73307d05316c68b50eb4',
    'dross/user/user.ld': '72a68003c62e6ba19dd041be0404e6afe5d21abd9062fe406ae5a7f831e545ac',
}


def require(test, reason):
    if not test:
        raise ValueError(reason)


common_path = ROOT / 'dross/aarch64/apple/prepare-ro-probes.py'
require(hashlib.sha256(common_path.read_bytes()).hexdigest() == COMMON, 'Unqualified common composer')
spec = importlib.util.spec_from_file_location('reviewed_ro_composer', common_path)
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)
sha, record, receipt = common.sha, common.record, common.receipt
source_map, artifact, verify_bundle = common.source_map, common.artifact, common.verify_bundle


def git_hash(commit, name):
    data = subprocess.check_output(['git', 'show', commit + ':' + name], cwd=ROOT)
    return hashlib.sha256(data).hexdigest()


def referenced(item):
    return receipt(Path(item['path']), item['sha256'])


def kernel_successor(old, new, owned):
    """Every changed byte is reviewed; two explicit additions are coverage only."""
    before, after = old['sources_before'], new['sources_before']
    changes, coverage = {}, {}
    for name in sorted(before.keys() | after.keys()):
        first, last = before.get(name), after.get(name)
        if first == last:
            continue
        if name in KERNEL_EXTRA_COVERAGE:
            require(first is None and last == KERNEL_EXTRA_COVERAGE[name]
                    and git_hash(old['head'], name) == last
                    and git_hash(ADOPTED, name) == last, 'Changed extra coverage: ' + name)
            coverage[name] = {'kernel8_recorded': False, 'kernel8_git': last, 'kernel9': last}
        else:
            item = owned.get(name)
            require(item is not None and item['before'] == first and item['after'] == last,
                    'Unreviewed kernel successor: ' + name)
            changes[name] = {'kernel8': first, 'kernel9': last}
    require(set(coverage) == set(KERNEL_EXTRA_COVERAGE) and len(changes) == 19,
            'Incomplete exact kernel9 successor')
    return changes, coverage


def configuration(base):
    lines = []
    owners = ('native apple-pcie-link @hardware/apple-pcie-link=hardware '
              '@hardware/apple-pcie-dma=dma @pmgrwifi=pmgr @pinctrlreset=pinctrl '
              '@smcradio=radio @linkready=ready')
    for line in base.splitlines():
        if line == 'channel wifiotp' or line.startswith('start apple-otp-export '):
            continue
        if line.startswith('native apple-watchdog '):
            require(line.endswith('%seconds=$apple-watchdog-seconds'), 'Unexpected base WDT')
            line = line.replace('%seconds=$apple-watchdog-seconds', '%seconds=0')
        if line.startswith('native apple-pcie-link '):
            require(line == ('native apple-pcie-link @hardware/apple-pcie-link=hardware '
                             '@pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio '
                             '@linkready=ready @wifiotp=snapshot'), 'Unexpected base cold owner')
            line = owners
        lines.append(line)
    text = '\n'.join(lines) + '\n'
    require(text.count(owners) == 1 and text.count(common.LOW_LINE) == 1
            and text.count('%seconds=0') == 1, 'Owner/low/WDT cardinality')
    for name in ['apple-pcie-link', 'apple-pmgr', 'apple-pinctrl', 'apple-smc',
                 'apple-usbd', 'apple-mtp', 'unix-netd', 'fsd']:
        require(text.count('native ' + name + ' ') == 1, 'Sole owner: ' + name)
    at = text.index(owners)
    require(text.index('start /usr/sbin/dropbear ') < at
            and text.index('require pmgrready ') < text.index(common.LOW_LINE) < at
            and text.index('require pinctrlready ') < text.index(common.LOW_LINE)
            and text.index('wait linkready 4000') > at, 'Recovery/readiness/low ordering')
    forbidden = ['snapshot', 'wifiotp', 'export', 'cpucheck', 'apple-agx', 'rv-desktop',
                 '%writable', 'entropy.seed', 'require linkready', 'native-check apple-pcie-link']
    require(not any(word in text for word in forbidden), 'Unselected or writable runtime')
    return text


def elf_profile(path):
    data = path.read_bytes()
    require(len(data) >= 64 and data[:7] == b'\x7fELF\x02\x01\x01'
            and struct.unpack_from('<HHI', data, 16) == (2, 183, 1)
            and struct.unpack_from('<H', data, 52)[0] == 64, 'Static A64 EXEC: ' + str(path))
    entry, phoff = struct.unpack_from('<QQ', data, 24)
    ents, count = struct.unpack_from('<HH', data, 54)
    require(ents == 56 and 0 < count <= 128 and phoff + count * 56 <= len(data), 'ELF header bounds')
    headers = [struct.unpack_from('<IIQQQQQQ', data, phoff + i * 56) for i in range(count)]
    loads = [h for h in headers if h[0] == 1]
    require(loads and not any(h[0] in (2, 3) for h in headers), 'ELF DYNAMIC/INTERP')
    require(all(h[1] & 3 != 3 and h[2] + h[5] <= len(data) and h[5] <= h[6]
                and h[3] + h[6] <= 1 << 64 and h[7] > 0 and h[7] & (h[7] - 1) == 0
                and h[2] % h[7] == h[3] % h[7] for h in loads), 'ELF load geometry/WX')
    require(any(h[1] & 1 and h[3] <= entry < h[3] + h[6] for h in loads), 'ELF executable entry')
    return {'entry': entry, 'program_headers': headers,
            'loads': [{'offset': h[2], 'filesz': h[5], 'memsz': h[6], 'flags': h[1],
                       'sha256': hashlib.sha256(data[h[2]:h[2] + h[5]]).hexdigest()} for h in loads]}


def admission(args):
    base = receipt(args.base_pack, BASE42)
    require(base['packed_payload_readback_verified'] and base['usb_writable'] is False
            and hashlib.sha256(base['config'].encode()).hexdigest()
            == base['source_modules']['init.conf']['sha256'], 'Accepted actual42 baseline')
    old = receipt(args.kernel8_handoff, KERNEL8)
    kernel = receipt(args.kernel9_handoff, KERNEL9)
    require(old['passed'] and kernel['passed'] and kernel['features'] == ['audit-test']
            and kernel['head'] == ADOPTED and kernel['native_high_available'] is False
            and not kernel['source_changes_after_build'] and not kernel['source_changes_after_smoke']
            and kernel['sources_after_build'] == kernel['sources_before']
            and kernel['normal_init_embedded_once'] and kernel['no_CPU_fixture_in_normal_image']
            and kernel['smoke_cpus'] == [1, 4]
            and kernel['kernel9_PCIe_profile'] == 'fixed6 plus separate SocDma mapping-only',
            'Completed matching normal kernel9 required')
    source_map(kernel['sources_before'])
    producer = receipt(args.kernel_proposal_handoff, KERNEL_PROPOSAL)
    kernel_owned = referenced(producer['owned_sources'])
    require(len(kernel_owned) == 28, 'Exact reviewed kernel payload count')
    for name, item in kernel_owned.items():
        source_map({name: item['after']})
        require(git_hash(ADOPTED, name) == item['after'], 'Kernel adoption Git: ' + name)
    changes, coverage = kernel_successor(old, kernel, kernel_owned)
    carrier = receipt(args.carrier_handoff, CARRIER)
    require(all(carrier['checks'].values()) and carrier['old_profile5_AWDO_compatible'] is False
            and carrier['runtime_profile_selector'] is False
            and carrier['kernel_contract']['link']['version'] == 6, 'Qualified physical carrier')
    source_map(carrier['owned_sources'])
    source_map(carrier['unchanged_consumed_sources'])
    for name, expected in carrier['owned_sources'].items():
        require(git_hash(ADOPTED, name) == expected, 'Carrier adoption Git: ' + name)
    identity = referenced(carrier['source_identity'])
    for name, item in identity['projection_only_workspace'].items():
        source_map({name: item['baseline']})
    qualified = referenced(carrier['qualification'])
    compiler = referenced(carrier['compiler_inputs'])
    names = compiler['actual_compiler_local_paths']
    require(compiler['passed'] and compiler['count'] == 93 and len(names) == 93
            and names == sorted(set(names)), 'Exact93 compiler path receipt')
    compiler_sources = {name: qualified['projection_sources'][name] for name in names}
    source_map(compiler_sources)
    low = receipt(args.low_checker_handoff, LOW8)
    require(low['passed'] and low['native_high_available'] is False and len(low['sources']) == 6
            and low['kernel_handoff_sha256'] == KERNEL8, 'Historical qualified low8 required')
    source_map(low['sources'])
    physical = carrier['artifacts']['apple-pcie-link']
    artifact(physical['raw'])
    artifact(physical['compact'])
    elf = referenced(carrier['ELF_qualification'])
    require(elf['passed'] and elf['artifacts']['apple-pcie-link']['raw'] == physical['raw']
            and elf['artifacts']['apple-pcie-link']['compact'] == physical['compact'], 'Carrier ELF provenance')
    selected = {name: base['source_modules'][name] for name in common.BASE_MODULES}
    selected.update({'init': kernel['artifacts']['init'],
                     'apple-audio-cutoff-low-check': low['artifacts']['compact'],
                     'apple-pcie-link': physical['compact']})
    require(len(selected) == 15 and not any(word in name for name in selected
                                          for word in ['export', 'cpucheck', 'pcid']), 'Fixed module cohort')
    paths = {name: artifact(item) for name, item in selected.items()}
    kernel_image = artifact(kernel['artifacts']['kernel.Image'])
    kernel_elf = artifact(kernel['artifacts']['kernel.elf'])
    normal = kernel_image.read_bytes()
    init = paths['init'].read_bytes()
    at = kernel['normal_init_image_offset']
    require(normal[at:at + len(init)] == init and normal.count(init) == 1, 'Normal init/kernel readback')
    for token in [b'j413-pcie-cold-link-v6', b'hardware/apple-pcie-dma', b'j413-pcie-retained-map-v1']:
        require(normal.count(token) == 1, 'Exact normal kernel contract literal')
    require(b'apple-retained-map-cpucheck' not in normal, 'CPU fixture in physical kernel')
    profiles = {name: elf_profile(path) for name, path in paths.items()
                if name not in ['rootfs.tar', 'tpmtfw-j413.bin']}
    profiles['kernel.elf'] = elf_profile(kernel_elf)
    return {'base': base, 'kernel': kernel, 'low': low, 'carrier': carrier, 'producer': producer,
            'selected': selected, 'paths': paths, 'image': kernel_image, 'ELFs': profiles,
            'compiler_sources': compiler_sources, 'changes': changes, 'coverage': coverage}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['base-pack', 'kernel8-handoff', 'kernel9-handoff', 'kernel-proposal-handoff',
                 'low-checker-handoff', 'carrier-handoff', 'work', 'out']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    require(not work.exists() and work != TASK and work.is_relative_to(TASK), 'New task packet directory')
    require(not out.exists() and 'results' in out.parts and 'target' not in out.parts, 'New primary evidence directory')
    prepared = admission(args)
    config = configuration(prepared['base']['config'])
    composer, helper, packer = record(Path(__file__).resolve()), record(common_path), record(ROOT / 'dross/rv64/pack.py')
    inputs = work / 'inputs'
    inputs.mkdir(parents=True)
    conf = inputs / 'init.conf'
    conf.write_text(config)
    paths = dict(prepared['paths'], **{'init.conf': conf})
    expected = {name: {'path': str(prepared['paths'][name]), 'bytes': item['bytes'], 'sha256': item['sha256']}
                for name, item in prepared['selected'].items()}
    expected['init.conf'] = record(conf)
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    bundle = inputs / 'desktop.bundle'
    pack(bundle, sorted(paths.items()), include_entropy=False)
    epoch = verify_bundle(bundle.read_bytes(), paths, expected)
    shutil.copyfile(prepared['image'], inputs / 'kernel.Image')
    require(sha(inputs / 'kernel.Image') == prepared['kernel']['artifacts']['kernel.Image']['sha256'], 'Copied kernel readback')
    for item in expected.values():
        artifact(item)
    after = admission(args)
    require(after['ELFs'] == prepared['ELFs'], 'ELF drift during packing')
    require(record(Path(__file__).resolve()) == composer and record(common_path) == helper
            and record(ROOT / 'dross/rv64/pack.py') == packer, 'Composer source drift')
    manifest = {
        'passed_pack_readback': True, 'physical_admission': 'Pending root review and root-owned hardware queue.',
        'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'adopted_runtime_source': ADOPTED, 'composer': composer, 'common_composer': helper, 'packer': packer,
        'receipts': {name: record(getattr(args, name.replace('-', '_'))) for name in
                     ['base-pack', 'kernel8-handoff', 'kernel9-handoff', 'kernel-proposal-handoff', 'low-checker-handoff', 'carrier-handoff']},
        'kernel9_reviewed_successor': prepared['changes'], 'kernel9_added_coverage_only': prepared['coverage'],
        'low8_kernel9_successor': {'historical_kernel': KERNEL8, 'selected_kernel': KERNEL9,
                                 'six_sources_unchanged': prepared['low']['sources'],
                                 'scope': 'Historical low8 ELF; explicit unchanged source/ABI/RT binding, no fabricated low9 receipt or physical timing claim.'},
        'compiler_paths93': prepared['compiler_sources'],
        'compiler_path_scope': 'Exact recorded native/CPU qualification union; fixture-only source is checked, its ELF is excluded.',
        'module_ELF_readback': prepared['ELFs'], 'source_modules': expected,
        'config': config, 'files': {name: record(inputs / name) for name in ['kernel.Image', 'desktop.bundle', 'init.conf']},
        'packed_payload_readback_verified': True, 'module_count': len(paths), 'boot_epoch': epoch, 'include_entropy': False,
        'external_watchdog_seconds_required': 60, 'watchdog_runtime_seconds': 0,
        'watchdog_policy': 'Runner must arm the external60s watchdog; seconds0 owner never feeds/reconfigures it. Arming is not observed by this composer.',
        'usb_writable': False, 'FSD_writable': False, 'native_high_available': False,
        'camera_enabled': False, 'GPU_or_desktop_process': False, 'exporters_or_snapshot_roles': False,
        'hardware_actions': False, 'new_endpoint_data_FW_BME_MSI_RID_RF_activation': False,
        'operation_scope': 'Inherited qualified USB/MTP/wired/readonly-FSD recovery and low-only checker; sole PMGR/pinctrl/SMC owners, then fixed profile6 native cold link plus one retained kernel-owned mapping-only attempt. USB/MTP firmware/DMA remain inherited baseline.',
        'deadline_contract': prepared['carrier']['deadline_contract'],
        'retention': 'No caller retry/unmap/restart/reclaim; on failure or late return park through external reset. Kernel fault/death retention remains a separate physical gate.',
    }
    out.mkdir(parents=True)
    (out / 'pack.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(inputs)


if __name__ == '__main__':
    main()
