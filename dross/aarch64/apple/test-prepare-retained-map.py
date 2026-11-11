#!/usr/bin/env python3
"""Host-only admission/corruption checks for the fixed mapping composer."""
import argparse
import ast
import copy
import importlib.util
import json
from pathlib import Path
import struct
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('mapping_composer', Path(__file__).with_name('prepare-retained-map.py'))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--primary', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    primary, out = args.primary.resolve(), args.out.resolve()
    assert not out.exists() and 'results' in out.parts and 'target' not in out.parts
    inputs = argparse.Namespace(
        base_pack=primary / 'wifi-otp/parser-fix-2/pack-1/pack.json',
        kernel8_handoff=primary / 'platform-probes/build-8/handoff.json',
        kernel9_handoff=primary / 'platform-probes/build-9/handoff.json',
        kernel_proposal_handoff=primary / 'wifi-dma-authority/kernel-proposal-1/handoff.json',
        low_checker_handoff=primary / 'audio/low-checker-1/root-build-8/handoff.json',
        carrier_handoff=primary / 'wifi-retained-map/userspace-1/handoff.json')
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

    prepared = m.admission(inputs)
    good('actual pinned kernel9/source/ELF cohort admission', lambda: check(len(prepared['paths']) == 15))
    good('composer syntax', lambda: ast.parse(Path(m.__file__).read_text()))
    config = m.configuration(prepared['base']['config'])
    good('fixed sole owners and private two-capsule role', lambda: check('@hardware/apple-pcie-dma=dma' in config))
    good('no exporters or snapshot roles', lambda: check(not any(v in config for v in ['snapshot', 'export', 'cpucheck'])))
    good('readonly filesystem and no watchdog feed', lambda: check('%writable' not in config and '%seconds=0' in config))
    base = prepared['base']['config']
    old_owner = next(line for line in base.splitlines() if line.startswith('native apple-pcie-link '))
    for name, value in [
        ('missing low checker', base.replace(m.common.LOW_LINE + '\n', '')),
        ('duplicate low checker', base + m.common.LOW_LINE + '\n'),
        ('duplicate power owner', base + next(line for line in base.splitlines() if line.startswith('native apple-pmgr ')) + '\n'),
        ('duplicate pinctrl owner', base + next(line for line in base.splitlines() if line.startswith('native apple-pinctrl ')) + '\n'),
        ('duplicate SMC owner', base + next(line for line in base.splitlines() if line.startswith('native apple-smc ')) + '\n'),
        ('missing readiness barrier', base.replace('require pinctrlready 5000 7265616479\n', '')),
        ('watchdog feeding', base.replace('%seconds=$apple-watchdog-seconds', '%seconds=60')),
        ('writable USB', base.replace('native apple-usbd ', 'native apple-usbd %writable=1 ')),
        ('writable FSD', base.replace('native fsd ', 'native fsd %writable=1 ')),
        ('changed original owner authority', base.replace(old_owner, old_owner + ' %profile=other')),
        ('injected exporter', base + 'start apple-dart-export @extra=snapshot\n'),
        ('injected GPU', base + 'native apple-agxd @extra=hardware\n'),
        ('injected desktop', base + 'native rv-desktop @extra=seat\n'),
        ('injected CPU fixture', base + 'native apple-retained-map-cpucheck\n'),
        ('blocking link failure teardown', base.replace('wait linkready 4000', 'require linkready 4000 7265616479')),
    ]:
        bad('config rejects ' + name, lambda value=value: m.configuration(value))
    old = m.receipt(inputs.kernel8_handoff, m.KERNEL8)
    new = m.receipt(inputs.kernel9_handoff, m.KERNEL9)
    owned = m.referenced(prepared['producer']['owned_sources'])
    good('exact19 changes and two added coverage inputs', lambda: check(tuple(map(len, m.kernel_successor(old, new, owned))) == (19, 2)))
    mutations = []
    for name, value in [('unknown kernel source', 'dross/kernel/src/unknown-map.rs'), ('ABI drift', 'dross/abi/src/lib.rs')]:
        changed = copy.deepcopy(new)
        changed['sources_before'][value] = '0' * 64
        mutations.append((name, old, changed))
    changed = copy.deepcopy(new)
    changed['sources_before'].pop('dross/kernel/src/platform/aarch64/dart.rs')
    mutations.append(('removed known kernel input', old, changed))
    changed = copy.deepcopy(old)
    changed['sources_before']['dross/kernel/src/process.rs'] = '0' * 64
    mutations.append(('wrong reviewed predecessor', changed, new))
    changed = copy.deepcopy(new)
    changed['sources_before']['dross/kernel/src/process.rs'] = '0' * 64
    mutations.append(('wrong reviewed successor', old, changed))
    for name in m.KERNEL_EXTRA_COVERAGE:
        changed = copy.deepcopy(new)
        changed['sources_before'][name] = '0' * 64
        mutations.append(('changed coverage ' + name, old, changed))
    changed = copy.deepcopy(new)
    changed['sources_before'].pop('dross/user/user.ld')
    mutations.append(('missing explicit added coverage', old, changed))
    for name, first, last in mutations:
        bad('successor rejects ' + name, lambda first=first, last=last: m.kernel_successor(first, last, owned))
    bad('kernel8 cannot provide kernel9 receipt', lambda: m.receipt(inputs.kernel8_handoff, m.KERNEL9))
    bad('wrong receipt digest', lambda: m.receipt(inputs.kernel9_handoff, '0' * 64))
    retired = prepared['carrier']['artifacts']['apple-retained-map-cpucheck']['compact']
    bad('retired CPU fixture cannot be selected', lambda: m.artifact(retired))
    with tempfile.TemporaryDirectory(prefix='composer-tests-', dir=m.TASK) as temporary:
        temp = Path(temporary)
        sys.path.insert(0, str(m.ROOT / 'dross/rv64'))
        from pack import pack
        modules = {'alpha': temp / 'alpha', 'beta': temp / 'beta'}
        for name, path in modules.items():
            path.write_bytes((name + '-qualified').encode())
        expected = {name: m.record(path) for name, path in modules.items()}
        bundle = temp / 'fixture.bundle'
        pack(bundle, sorted(modules.items()), include_entropy=False)
        data = bundle.read_bytes()
        good('exact selected bundle payloads and epoch', lambda: check(m.verify_bundle(data, modules, expected).isdigit()))

        def edit(at, value, fmt=None):
            changed = bytearray(data)
            if fmt:
                struct.pack_into(fmt, changed, at, value)
            else:
                changed[at:at + len(value)] = value
            return bytes(changed)

        first = struct.unpack_from('<Q', data, 16 + 64)[0]
        epoch = struct.unpack_from('<Q', data, 176 + 64)[0]
        for name, changed in [
            ('magic', edit(0, b'BADMAGIC')), ('count', edit(8, 49, '<Q')),
            ('duplicate', edit(96, b'alpha\0' + bytes(58))),
            ('unselected entropy', edit(96, b'entropy.seed\0' + bytes(51))),
            ('unaligned offset', edit(80, first + 1, '<Q')), ('header overlap', edit(80, 0, '<Q')),
            ('out of bounds', edit(80, len(data) + 4096, '<Q')), ('zero length', edit(88, 0, '<Q')),
            ('overlap', edit(160, first, '<Q')), ('payload hash', edit(first, b'X')),
            ('bad epoch', edit(epoch, b'X')), ('truncation', data[:4096]),
        ]:
            bad('bundle rejects ' + name, lambda changed=changed: m.verify_bundle(changed, modules, expected))
        modules['alpha'].write_bytes(b'changed')
        bad('bundle rejects source mutation after pack', lambda: m.verify_bundle(data, modules, expected))
        bad('artifact rejects changed hash', lambda: m.artifact(expected['alpha']))
        bad('artifact rejects non-target source', lambda: m.artifact(m.record(inputs.kernel9_handoff)))
        elf = bytearray(4096)
        elf[:7] = b'\x7fELF\x02\x01\x01'
        struct.pack_into('<HHI', elf, 16, 2, 183, 1)
        struct.pack_into('<QQ', elf, 24, 0x40000100, 64)
        struct.pack_into('<HH', elf, 54, 56, 1)
        struct.pack_into('<H', elf, 52, 64)
        struct.pack_into('<IIQQQQQQ', elf, 64, 1, 5, 0, 0x40000000, 0x40000000, 4096, 4096, 4096)
        file = temp / 'synthetic.elf'
        file.write_bytes(elf)
        good('synthetic valid static A64 ELF geometry', lambda: m.elf_profile(file))
        for name, at, fmt, value in [
            ('wrong architecture', 18, '<H', 62), ('dynamic type', 16, '<H', 3),
            ('wrong version', 20, '<I', 0), ('ELF header size', 52, '<H', 0),
            ('header bounds', 32, '<Q', 4096), ('program entry size', 54, '<H', 64),
            ('DYNAMIC segment', 64, '<I', 2), ('WX load', 68, '<I', 7),
            ('load file bounds', 96, '<Q', 8192), ('memsz too short', 104, '<Q', 1),
            ('entry outside text', 24, '<Q', 0),
        ]:
            changed = bytearray(elf)
            struct.pack_into(fmt, changed, at, value)
            file.write_bytes(changed)
            bad('ELF rejects ' + name, lambda: m.elf_profile(file))
        original = m.common.ROOT
        try:
            m.common.ROOT = temp
            test = temp / 'source.rs'
            test.write_text('frozen')
            digest = m.sha(test)
            good('exact source hash admission', lambda: m.source_map({'source.rs': digest}))
            test.write_text('changed')
            bad('source drift rejected', lambda: m.source_map({'source.rs': digest}))
        finally:
            m.common.ROOT = original
    out.mkdir(parents=True)
    result = {'passed': True, 'case_count': len(cases), 'cases': cases,
              'composer': m.record(Path(m.__file__)), 'test_source': m.record(Path(__file__).resolve()),
              'common_composer': m.record(m.common_path), 'kernel9': m.record(inputs.kernel9_handoff),
              'scope': 'Host-only actual receipt/source admission plus synthetic corruption/authority/order checks. Synthetic ELF/bundle/backend data is not hardware or physical-kernel provenance.',
              'temporary_fixtures_removed': True, 'hardware_actions': False}
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print('PASS composer host checks:', len(cases))


if __name__ == '__main__':
    main()
