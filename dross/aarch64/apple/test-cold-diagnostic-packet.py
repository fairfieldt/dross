#!/usr/bin/env python3
"""Negative admission controls over a complete actual packet; CPU only."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import sys
sys.dont_write_bytecode = True
path = Path(__file__).with_name('check-cold-diagnostic-packet.py')
spec = importlib.util.spec_from_file_location('cold_admission', path)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


def main():
    packet = Path(sys.argv[1])
    image = (packet / 'kernel.Image').read_bytes()
    manifest = json.loads((packet / 'manifest.json').read_text())
    mode = next(iter(manifest['cohorts']))
    bundle = (packet / (mode + '.bundle')).read_bytes()
    positive = checker.check(image, bundle, manifest)
    rejected = []

    def reject(label, mutate, reason):
        m = copy.deepcopy(manifest)
        i, b = mutate(m, image, bundle)
        try:
            checker.check(i, b, m, verify_sources=False)
        except ValueError as error:
            assert reason in str(error), (label, str(error), reason)
            rejected.append(dict(case=label, refused=str(error)))
        else:
            raise AssertionError('admitted forbidden packet: ' + label)

    def field(key, value):
        def mutate(m, i, b):
            m[key] = value
            return i, b
        return mutate

    def cohort_field(key, value):
        def mutate(m, i, b):
            m['cohorts'][mode][key] = value
            return i, b
        return mutate

    def replace_image(transform):
        def mutate(m, i, b):
            i = transform(i)
            m['Image'] = dict(bytes=len(i), sha256=checker.digest(i))
            return i, b
        return mutate

    def corrupt_table(offset, value):
        def mutate(m, i, b):
            data = bytearray(b)
            struct.pack_into('<Q', data, offset, value)
            b = bytes(data)
            m['cohorts'][mode]['bundle'] = dict(bytes=len(b), sha256=checker.digest(b))
            return i, b
        return mutate

    reject('private kernel features', field('kernel_features', ['cold-progress-fixture']), 'normal restricted')
    reject('runtime watchdog enabled', field('runtime_seconds', 60), 'normal restricted')
    reject('writable root', field('rootfs_read_only', False), 'normal restricted')
    reject('extra continuation', cohort_field('cold_syscall_prefix', manifest['cohorts'][mode]['cold_syscall_prefix'] + ['PASSIVE1']), 'diagnostic prefix')
    reject('false terminal phase', cohort_field('expected_terminal_phase', 'ForbiddenTerminalPhase'), 'diagnostic prefix')
    reject('Image changed', lambda m, i, b: (i + b'x', b), 'Image binding')
    reject('CPU feature marker despite forged Image hash', replace_image(lambda i: i + b'DROSS_COLD_PROGRESS_CPU_FIXTURE_V1'), 'CPU or private')
    init = checker.members(bundle)['init']
    reject('second embedded init despite forged Image hash', replace_image(lambda i: i + init), 'true init')
    reject('wrong member count despite forged bundle hash', corrupt_table(8, 16), 'exact17members')
    reject('member points into table despite forged bundle hash', corrupt_table(16 + 64, 0), 'member identity/range')

    def actor(m, i, b):
        m['native_ELFs']['apple-pcie-link']['sha256'] = '0' * 64
        return i, b
    reject('actor metadata differs from ELF', actor, 'native ELF')

    def sdk(m, i, b):
        m['full_provenance']['SDK']['main']['dross-rt']['manifest_path'] = '/foreign/dross/user/rt/Cargo.toml'
        return i, b
    reject('foreign SDK metadata', sdk, 'same-source SDK')
    print(json.dumps(dict(positive=positive, rejected=rejected, passed=True,
                          image_sha256=hashlib.sha256(image).hexdigest(),
                          bundle_sha256=hashlib.sha256(bundle).hexdigest()), indent=2))


if __name__ == '__main__':
    main()
