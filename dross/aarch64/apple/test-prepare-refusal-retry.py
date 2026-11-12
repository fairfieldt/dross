#!/usr/bin/env python3
"""Actual48 bundle admission and synthetic strict diagnostic-delta controls."""
import argparse
import ast
import copy
import importlib.util
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('refusal_retry', Path(__file__).with_name('prepare-refusal-retry.py'))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--primary', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    primary, out = args.primary.resolve(), args.out.resolve()
    assert not out.exists() and 'results' in out.parts and 'target' not in out.parts
    cases = []

    def good(name, function):
        function()
        cases.append({'case': name, 'passed': True})

    def bad(name, function):
        try:
            function()
        except (ValueError, OSError) as error:
            cases.append({'case': name, 'passed': True, 'rejected': str(error)})
        else:
            raise AssertionError('Accepted ' + name)

    def check(value):
        if not value:
            raise AssertionError('Failed check')

    pack = m.receipt(primary / 'wifi-retained-map/physical-1/pack.json', m.PACK48)
    actual = m.receipt(primary / 'wifi-retained-map/native-1/acceptance.json', m.ACTUAL48)
    good('composer syntax', lambda: ast.parse(Path(m.__file__).read_text()))
    paths, original, epoch, profiles = m.bundle48(pack, actual)
    good('actual48 exact16modules/older epoch/13moduleELFs', lambda: check(len(paths) == 16 and len(profiles) == 13 and epoch == pack['boot_epoch']))
    for name, field, value in [
        ('writable USB', 'usb_writable', True), ('writable FSD', 'FSD_writable', True),
        ('high admission', 'native_high_available', True), ('watchdog feed', 'watchdog_runtime_seconds', 60),
        ('entropy repack', 'include_entropy', True), ('camera', 'camera_enabled', True),
        ('exporter role', 'exporters_or_snapshot_roles', True), ('wrong module count', 'module_count', 17),
    ]:
        changed = copy.deepcopy(pack)
        changed[field] = value
        bad('bundle admission rejects ' + name, lambda changed=changed: m.bundle48(changed, actual))
    for name, mutate in [
        ('wrong prior ticket', lambda x: x.update(ticket=47)),
        ('unreleased prior run', lambda x: x.update(released=False)),
        ('changed packet receipt', lambda x: x.update(packet_sha256='0' * 64)),
        ('unproved source stability', lambda x: x.update(source_changes_after=['changed'])),
        ('prior MAP admission', lambda x: x['native_facts'].update(MAP_attempted=True)),
    ]:
        changed = copy.deepcopy(actual)
        mutate(changed)
        bad('retry rejects ' + name, lambda changed=changed: m.bundle48(pack, changed))
    old = m.receipt(primary / 'platform-probes/build-9/handoff.json', m.KERNEL9)
    # These fabricated hashes test only the delta grammar; they are never
    # passed to receipt admission or used to create a packet/kernel claim.
    owned = {name: {'before': old['sources_before'].get(name), 'after': '1' * 64}
             for name in m.DIAGNOSTIC_PATHS}
    synthetic = copy.deepcopy(old)
    for name, item in owned.items():
        if name.startswith('dross/kernel/src/') and name.endswith('.rs'):
            synthetic['sources_before'][name] = item['after']
    good('synthetic exact diagnostic-only source grammar', lambda: check(len(m.controlled_successor(old, synthetic, owned)) == 7))
    for name, mutate in [
        ('ABI delta', lambda x: x['sources_before'].update({'dross/abi/src/lib.rs': '2' * 64})),
        ('RT delta', lambda x: x['sources_before'].update({'dross/user/rt/src/sys.rs': '2' * 64})),
        ('capsule delta', lambda x: x['sources_before'].update({'dross/kernel/src/platform/aarch64/pcie_dma/capsule.rs': '2' * 64})),
        ('bootstrap delta', lambda x: x['sources_before'].update({'dross/kernel/src/platform/aarch64/pcie_dma/bootstrap.rs': '2' * 64})),
        ('new ignored coverage', lambda x: x['sources_before'].update({'dross/aarch64/unreviewed.py': '2' * 64})),
        ('removed unchanged input', lambda x: x['sources_before'].pop('dross/abi/src/lib.rs')),
        ('wrong reviewed successor', lambda x: x['sources_before'].update({'dross/kernel/src/platform/aarch64/pcie_dma/core.rs': '2' * 64})),
        ('missing tracer module', lambda x: x['sources_before'].pop('dross/kernel/src/platform/aarch64/pcie_dma/trace.rs')),
    ]:
        changed = copy.deepcopy(synthetic)
        mutate(changed)
        bad('delta grammar rejects ' + name, lambda changed=changed: m.controlled_successor(old, changed, owned))
    missing = copy.deepcopy(owned)
    missing.pop('dross/kernel/src/platform/aarch64/pcie_dma/README.md')
    bad('delta grammar requires exact reviewed path set', lambda: m.controlled_successor(old, synthetic, missing))
    extra = copy.deepcopy(owned)
    extra['dross/abi/src/lib.rs'] = {'before': old['sources_before']['dross/abi/src/lib.rs'], 'after': '2' * 64}
    bad('reviewed set cannot broaden to ABI', lambda: m.controlled_successor(old, synthetic, extra))
    bad('kernel9 cannot provide kernel10 pin', lambda: m.receipt(primary / 'platform-probes/build-9/handoff.json', '0' * 64))
    with tempfile.TemporaryDirectory(prefix='retry-tests-', dir=m.TASK) as directory:
        temp = Path(directory)
        first, second = temp / 'old', temp / 'copy'
        first.write_bytes(b'identical controlled bytes')
        expected = m.record(first)
        good('exact byte copy preserves source identity', lambda: m.copy_unchanged(first, second, expected))
        good('copied bytes equal source', lambda: check(first.read_bytes() == second.read_bytes()))
        first.write_bytes(b'changed source')
        bad('copy refuses changed source bytes', lambda: m.copy_unchanged(first, second, expected))
    result = {'passed': True, 'case_count': len(cases), 'cases': cases,
              'composer': m.record(Path(m.__file__)), 'test_source': m.record(Path(__file__).resolve()),
              'actual48_bundle': pack['files']['desktop.bundle'], 'actual48_epoch': epoch,
              'actual48_receipt': m.record(primary / 'wifi-retained-map/native-1/acceptance.json'),
              'scope': 'Host-only actual48 byte/source/module admission and explicitly synthetic diagnostic source-delta grammar. No kernel10 receipt, completed diagnostic admission or hardware claim.',
              'temporary_fixtures_removed': True, 'hardware_actions': False}
    out.mkdir(parents=True)
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print('PASS retry host controls:', len(cases))


if __name__ == '__main__':
    main()
