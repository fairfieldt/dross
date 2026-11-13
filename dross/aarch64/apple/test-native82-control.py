#!/usr/bin/env python3
"""Actual-byte admission controls for the fixed Native82 paired packet."""
import copy
import importlib.util
import json
from pathlib import Path
import sys
sys.dont_write_bytecode = True
path = Path(__file__).with_name('prepare-native82-control.py')
spec = importlib.util.spec_from_file_location('native82_assembly', path)
assembly = importlib.util.module_from_spec(spec)
spec.loader.exec_module(assembly)


def main():
    donor = Path(sys.argv[1])
    image = (donor / 'kernel.Image').read_bytes()
    bundle = (donor / 'wifi-passive1-progress.bundle').read_bytes()
    manifest = json.loads((donor / 'manifest.json').read_text())
    result, control = assembly.assemble(image, bundle, manifest, '0' * 40)
    checker = assembly.load('control_checker_test', path.with_name('check-cold-diagnostic-packet.py'))
    qualified = checker.check(image, result, control)
    before, after = checker.members(bundle), checker.members(result)
    assert control['source'] == assembly.PAYLOAD_SOURCE
    assert all(before[n] == after[n] for n in before if n != 'init.conf')
    offsets = [i for i, (a, b) in enumerate(zip(bundle, result)) if a != b]
    assert offsets == control['paired_control']['changed_bundle_offsets'] and len(offsets) == 8
    assert len(result) == len(bundle) and assembly.sha(result) == assembly.EXPECTED_BUNDLE
    refused = []
    for label, bad_image, bad_bundle, bad_manifest in [
        ('changed Image', image + b'x', bundle, manifest),
        ('changed bundle padding', image, bundle[:-1] + bytes([bundle[-1] ^ 1]), manifest),
        ('false compiled source', image, bundle, {**manifest, 'source': '0' * 40}),
    ]:
        try:
            assembly.assemble(bad_image, bad_bundle, copy.deepcopy(bad_manifest), '0' * 40)
        except ValueError as error:
            refused.append(dict(case=label, refused=str(error)))
        else:
            raise AssertionError(label)
    print(json.dumps(dict(passed=True, qualified=qualified, changed_bytes=len(offsets),
                         control_bundle_sha256=assembly.sha(result), rejected=refused,
                         invariant='Image, all13actors, base data, boot epoch, table and padding unchanged'), indent=2))


if __name__ == '__main__':
    main()
