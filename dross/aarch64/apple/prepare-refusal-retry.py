#!/usr/bin/env python3
"""Copy actual48's readonly bundle; replace its reviewed normal kernel only."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(subprocess.check_output(['git', '-C', str(Path(__file__).resolve().parent),
                                    'rev-parse', '--show-toplevel'], text=True).strip())
TASK = ROOT / 'target/apple-m2/wifi-retained-map'
MAPPING_COMPOSER = 'b0eb6b9e4bf9f6c695b609069130df914bd5bc0570a971f4a8bbb06bf8072879'
ACTUAL48 = 'a7d9a020b919a0892bfe223f3c63297283750ac8c48b6365cbcd3b90646b4c95'
PACK48 = '093fa1708ab78b2e93d345dab9c18f92d85fd6deae30319de52a5a5eaac40051'
KERNEL9 = '206bd45cf05e81dd89644e484426a153c8a24e5e9b7f8e6a3ed3724725852201'
# Immutable receipts bind the reviewed normal image and both source deltas.
KERNEL11 = '712fc7e27d49e08dc8f352f5746f3a63a4c0d76894bfd03d6e9907bcd4a31eb5'
DIAGNOSTIC = 'a64e04c401b3dcc74b0fbbc0c0cf86268b54848c39779fa7f7373ccd9ad56616'
ADOPTED = '6bf20695b03aa96b47dafa35d1038a5a43ded7d6'
DIAGNOSTIC_COMMIT = 'eed335067f25bb03ba091286b968e26c47ca9257'
MEMORY_REPAIR = 'd7b8a573160f27804c8415b64b6b81cabee3ea88297d24b1ba7f7fdb657bd278'
MEMORY_ADOPTION = 'f122f0826ae59041aa845353b45726e493ab5e9e576bd5cc4ca998bfcd2b90db'
MEMORY_PATHS = {'dross/kernel/src/' + name for name in
                ['ipc.rs', 'sched.rs', 'platform/fdt/boot.rs']}
DIAGNOSTIC_PATHS = {
    'dross/kernel/src/platform/aarch64/pcie_dma/' + name for name in
    ['core.rs', 'config.rs', 'owner.rs', 'native.rs', 'mod.rs', 'trace.rs', 'README.md', 'owner_tests.rs']
} | {
    'dross/kernel/tools/pcie-retained-check/' + name for name in
    ['build.rs', 'src/lib.rs', 'src/tests.rs', 'src/diagnostic_tests.rs', 'qualify.py', 'README.md']
}


def require(test, reason):
    if not test:
        raise ValueError(reason)


mapping_path = ROOT / 'dross/aarch64/apple/prepare-retained-map.py'
require(hashlib.sha256(mapping_path.read_bytes()).hexdigest() == MAPPING_COMPOSER, 'Unqualified mapping validator')
spec = importlib.util.spec_from_file_location('reviewed_mapping_validator', mapping_path)
mapping = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mapping)
sha, record, receipt = mapping.sha, mapping.record, mapping.receipt
artifact, source_map = mapping.artifact, mapping.source_map
verify_bundle, elf_profile = mapping.verify_bundle, mapping.elf_profile


def controlled_successor(old, new, owned):
    """No ignored path or source-coverage exception exists for this retry."""
    require(set(owned) == DIAGNOSTIC_PATHS | MEMORY_PATHS,
            'Exact reviewed diagnostic and collector-repair path set')
    before, after = old['sources_before'], new['sources_before']
    changes = {}
    for name in sorted(before.keys() | after.keys()):
        first, last = before.get(name), after.get(name)
        if first == last:
            continue
        item = owned.get(name)
        require(item is not None and item['before'] == first and item['after'] == last,
                'Unreviewed successor source delta: ' + name)
        changes[name] = {'kernel9': first, 'kernel11': last}
    expected = {name for name, item in owned.items()
                if name.startswith('dross/kernel/src/') and name.endswith('.rs')
                and item['before'] != item['after']}
    require(set(changes) == expected, 'Incomplete reviewed native source delta')
    return changes


def bundle48(pack, acceptance):
    require(acceptance['ticket'] == 48 and acceptance['released']
            and acceptance['packet_sha256'] == PACK48
            and acceptance['kernel_handoff_sha256'] == KERNEL9
            and acceptance['native_facts']['CREATE_status'] == 'Busy'
            and acceptance['native_facts']['MAP_attempted'] is False
            and not acceptance['source_changes_after'], 'Concrete recovered actual48 refusal')
    require(pack['module_count'] == 16 and pack['packed_payload_readback_verified']
            and pack['include_entropy'] is False and pack['usb_writable'] is False
            and pack['FSD_writable'] is False and pack['native_high_available'] is False
            and pack['exporters_or_snapshot_roles'] is False
            and pack['watchdog_runtime_seconds'] == 0
            and pack['external_watchdog_seconds_required'] == 60
            and pack['camera_enabled'] is False, 'Exact readonly actual48 cohort')
    source_map(pack['compiler_paths93'])
    require(len(pack['compiler_paths93']) == 93, 'Exact unchanged93 compiler paths')
    low = pack['low8_kernel9_successor']['six_sources_unchanged']
    require(len(low) == 6, 'Exact unchanged low6 sources')
    source_map(low)
    paths = {name: artifact(item) for name, item in pack['source_modules'].items()}
    require(len(paths) == 16 and not any(word in name for name in paths
                                      for word in ['cpucheck', 'export', 'pcid']), 'Unchanged module names')
    original = {name: artifact(item) for name, item in pack['files'].items()}
    require(set(original) == {'kernel.Image', 'desktop.bundle', 'init.conf'}, 'Exact actual48 file cohort')
    require(original['init.conf'].read_bytes() == pack['config'].encode(), 'Actual48 config bytes')
    epoch = verify_bundle(original['desktop.bundle'].read_bytes(), paths, pack['source_modules'])
    require(epoch == pack['boot_epoch'], 'Actual48 recorded epoch')
    profiles = {name: elf_profile(path) for name, path in paths.items()
                if name not in ['rootfs.tar', 'tpmtfw-j413.bin', 'init.conf']}
    for name, profile in profiles.items():
        require(json.loads(json.dumps(profile)) == pack['module_ELF_readback'][name], 'Module ELF drift: ' + name)
    return paths, original, epoch, profiles


def copy_unchanged(original, destination, expected):
    shutil.copyfile(original, destination)
    require(destination.stat().st_size == expected['bytes'] and sha(destination) == expected['sha256'],
            'Diagnostic copy byte mismatch: ' + destination.name)


def normal_successor(old, new, owned):
    require(old['passed'] and new['passed'] and old['features'] == new['features'] == ['audit-test']
            and new['head'] == ADOPTED and new['native_high_available'] is False
            and new['physical_actions'] is False
            and new['normal_init_embedded_once'] and new['no_CPU_fixture_in_normal_image']
            and new['smoke_cpus'] == [1, 4]
            and not new['source_changes_after_build'] and not new['source_changes_after_smoke']
            and new['sources_before'] == new['sources_after_build'] == new['sources_after_smoke']
            and new['source_count'] == 228, 'Passed normal successor and unchanged source freeze')
    require(new['diagnostic_handoff_sha256'] == DIAGNOSTIC
            and new['diagnostic_source_commit'] == DIAGNOSTIC_COMMIT
            and new['memory_repair_proposal'] == 'acf613bdd99366872e400e2d7b4c75f3ecf5442f'
            and new['memory_repair_handoff_sha256'] == MEMORY_REPAIR
            and new['memory_repair_adoption_sha256'] == MEMORY_ADOPTION,
            'Reviewed diagnostic and collector repair provenance')
    require(all(c['status'] == 0 for c in new['commands'])
            and {'hvf-1', 'hvf-4', 'build-init', 'build-kernel'}
            <= {c['name'] for c in new['commands']}, 'Completed source build and CPU checks')
    for field in ['bytes', 'sha256']:
        require(old['artifacts']['init'][field] == new['artifacts']['init'][field],
                'Unchanged true init: ' + field)
    return controlled_successor(old, new, owned)


def admission(args):
    require(KERNEL11 is not None, 'Await passed root normal kernel11 receipt')
    pack = receipt(args.actual48_pack, PACK48)
    actual = receipt(args.actual48_acceptance, ACTUAL48)
    paths, original, epoch, profiles = bundle48(pack, actual)
    old = receipt(args.kernel9_handoff, KERNEL9)
    new = receipt(args.kernel11_handoff, KERNEL11)
    diagnostic = receipt(args.diagnostic_handoff, DIAGNOSTIC)
    require(diagnostic['base'] == old['head'] == mapping.ADOPTED
            and diagnostic['patch']['owned_count'] == 14
            and diagnostic['acceptance']['host_tests'] == 36
            and diagnostic['acceptance']['negative_controls'] == 4
            and not diagnostic['acceptance']['source_changes'], 'Qualified fixed diagnostic')
    owned = mapping.referenced(diagnostic['owned_sources'])
    require(set(owned) == DIAGNOSTIC_PATHS, 'Exact diagnostic14 payloads')
    memory = receipt(args.memory_handoff, MEMORY_REPAIR)
    adopted = receipt(args.memory_adoption, MEMORY_ADOPTION)
    require(adopted['passed'] and adopted['proposal'] == memory['commit']
            and adopted['head_after'] == ADOPTED and set(adopted['owned']) == MEMORY_PATHS
            and memory['validation']['fixed_4cpu'] == 20
            and memory['validation']['fixed_1cpu'] == 1
            and memory['validation']['host_tests'] == 23,
            'Reviewed real collector regression repair')
    require(not (owned.keys() & adopted['owned'].keys()), 'Disjoint reviewed source deltas')
    owned = owned | adopted['owned']
    changes = normal_successor(old, new, owned)
    source_map(new['sources_before'])
    source_map(memory['source_sha256'])
    for name, item in owned.items():
        source_map({name: item['after']})
        require(mapping.git_hash(ADOPTED, name) == item['after'], 'Git source adoption: ' + name)
    normal = artifact(new['artifacts']['kernel.Image'])
    raw = artifact(new['artifacts']['kernel.elf'])
    init = artifact(new['artifacts']['init']).read_bytes()
    require(init == paths['init'].read_bytes(), 'Actual48 init bytes')
    for data, field in [(normal.read_bytes(), 'normal_init_image_offset'),
                        (raw.read_bytes(), 'normal_init_elf_offset')]:
        at = new[field]
        require(data[at:at + len(init)] == init and data.count(init) == 1,
                'True init embedded exactly once')
    for token in [b'j413-pcie-cold-link-v6', b'hardware/apple-pcie-dma',
                  b'j413-pcie-retained-map-v1', b'pcie-dma-refuse op=']:
        require(normal.read_bytes().count(token) == 1, 'Normal kernel contract literal')
    require(b'apple-retained-map-cpucheck' not in normal.read_bytes(), 'CPU fixture in native kernel')
    return {'pack': pack, 'kernel': new, 'owned': owned, 'changes': changes,
            'paths': paths, 'original': original, 'epoch': epoch, 'profiles': profiles,
            'image': normal, 'kernel_elf': elf_profile(raw)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    receipts = ['actual48-acceptance', 'actual48-pack', 'kernel9-handoff', 'kernel11-handoff',
                'diagnostic-handoff', 'memory-handoff', 'memory-adoption']
    for name in receipts + ['work', 'out']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    require(not work.exists() and work != TASK and work.is_relative_to(TASK), 'New retry directory')
    require(not out.exists() and 'results' in out.parts and 'target' not in out.parts, 'New primary evidence directory')
    prepared = admission(args)
    composer = record(Path(__file__).resolve())
    inputs = work / 'inputs'
    inputs.mkdir(parents=True)
    for name in ['desktop.bundle', 'init.conf']:
        copy_unchanged(prepared['original'][name], inputs / name, prepared['pack']['files'][name])
    copy_unchanged(prepared['image'], inputs / 'kernel.Image', prepared['kernel']['artifacts']['kernel.Image'])
    require(verify_bundle((inputs / 'desktop.bundle').read_bytes(), prepared['paths'],
                          prepared['pack']['source_modules']) == prepared['epoch'],
            'Copied unchanged bundle and older epoch')
    after = admission(args)
    require(after['profiles'] == prepared['profiles'] and record(Path(__file__).resolve()) == composer,
            'No source, module or composer drift during copy')
    pack = prepared['pack']
    manifest = {
        'passed_pack_readback': True, 'physical_admission': 'Pending root review and hardware queue',
        'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'adopted_runtime_source': ADOPTED, 'composer': composer,
        'receipts': {name: record(getattr(args, name.replace('-', '_'))) for name in receipts},
        'reviewed_source_deltas': prepared['changes'], 'reviewed_payloads17': prepared['owned'],
        'compiler_paths93': pack['compiler_paths93'], 'low8_kernel9_successor': pack['low8_kernel9_successor'],
        'module_ELF_readback': prepared['profiles'] | {'kernel.elf': prepared['kernel_elf']},
        'source_modules': pack['source_modules'], 'config': pack['config'],
        'files': {name: record(inputs / name) for name in ['kernel.Image', 'desktop.bundle', 'init.conf']},
        'packed_payload_readback_verified': True, 'module_count': 16, 'boot_epoch': prepared['epoch'],
        'epoch_policy': 'Explicit byte-identical older actual48 epoch; readonly diagnostic reuse only',
        'bundle_and_config_byte_identical_to_actual48': True, 'include_entropy': False,
        'external_watchdog_seconds_required': 60, 'watchdog_runtime_seconds': 0,
        'usb_writable': False, 'FSD_writable': False, 'native_high_available': False,
        'camera_enabled': False, 'GPU_or_desktop_process': False, 'exporters_or_snapshot_roles': False,
        'hardware_actions': False, 'new_endpoint_data_FW_BME_MSI_RID_RF_activation': False,
        'operation_scope': 'Same actual48 mapping-only caller and readonly recovery cohort. New normal image adds cached PCIe refusal diagnostics and the separately reviewed collector completion buffer repair.',
        'deadline_contract': pack['deadline_contract'], 'retention': pack['retention'],
        'fault_limit': 'No new fault/IRQ containment or endpoint activation; native abort/stall may prevent a diagnostic return',
    }
    out.mkdir(parents=True)
    (out / 'pack.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(inputs)


if __name__ == '__main__':
    main()
