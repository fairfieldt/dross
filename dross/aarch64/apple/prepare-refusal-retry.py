#!/usr/bin/env python3
"""Copy actual48's readonly diagnostic bundle; replace only reviewed kernel10."""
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
# Final packet admission stays unavailable until root supplies both receipts.
KERNEL10 = None
DIAGNOSTIC = None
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
    """No ignored path or new source-coverage exception exists for this retry."""
    require(set(owned) == DIAGNOSTIC_PATHS, 'Exact reviewed diagnostic path set')
    before, after = old['sources_before'], new['sources_before']
    changes = {}
    for name in sorted(before.keys() | after.keys()):
        first, last = before.get(name), after.get(name)
        if first == last:
            continue
        item = owned.get(name)
        require(item is not None and item['before'] == first and item['after'] == last,
                'Unreviewed kernel10 source delta: ' + name)
        changes[name] = {'kernel9': first, 'kernel10': last}
    expected = {name for name, item in owned.items()
                if name.startswith('dross/kernel/src/') and name.endswith('.rs')
                and item['before'] != item['after']}
    require(set(changes) == expected, 'Incomplete reviewed kernel10 native delta')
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['actual48-acceptance', 'actual48-pack', 'kernel9-handoff', 'kernel10-handoff',
                 'diagnostic-handoff', 'work', 'out']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    require(KERNEL10 is not None and DIAGNOSTIC is not None, 'Await reviewed diagnostic and passed root kernel10 receipts')
    require(not work.exists() and work != TASK and work.is_relative_to(TASK), 'New retry directory')
    require(not out.exists() and 'results' in out.parts and 'target' not in out.parts, 'New primary evidence directory')
    # Root's final diagnostic handoff schema and pins are intentionally pending;
    # no packet, fake matching receipt or bypass of old admission is available.
    raise ValueError('Final diagnostic receipt admission not yet qualified')


if __name__ == '__main__':
    main()
