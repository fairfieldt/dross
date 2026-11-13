#!/usr/bin/env python3
"""Mode-only topology control for the exact Native82 4b packet; no execution.

All Image, actor, base-data, table, padding and boot-epoch bytes are preserved.
Only the eight different init.conf mode bytes change. Compiled-source identity
remains 4b; the assembler's committed source identity is recorded separately.
"""
import argparse
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import sys
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PAYLOAD_SOURCE = '4b2715d3a742fd97d9ead49db8ec3a6a03a4d208'
HASHES = {'kernel.Image': '4bb61df689f2482fcc782e71d48ba949b1ff75ee9104b6264711a6122cbdf637',
          'wifi-passive1-progress.bundle': '4a2191bfa283f49302efd53f9af3e525194838aa74e18e0d9d561720260f12a1',
          'manifest.json': '36fd8317c33ece18bd98651346ee1f5959a692c224f51d800b26ad18fd298293'}
EXPECTED_BUNDLE = 'cc2012b2444dbc5a5151ac29bcad0554977559907f425f621ff57d8d687d0fa2'


def sha(data):
    return hashlib.sha256(data).hexdigest()


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def assemble(image, bundle, manifest, assembly_source):
    for name, data in [('kernel.Image', image), ('wifi-passive1-progress.bundle', bundle)]:
        if sha(data) != HASHES[name]:
            raise ValueError('fixed Native82 donor ' + name)
    if manifest['source'] != PAYLOAD_SOURCE:
        raise ValueError('compiled payload source')
    checker = load('native82_checker', HERE / 'check-cold-diagnostic-packet.py')
    recipe = load('native82_recipe', HERE / 'prepare-native-driver-cohorts.py')
    parts = checker.members(bundle)
    config = parts['init.conf']
    before, after = b'%mode=cold-passive1-progress', b'%mode=cold-topology-progress'
    if config.count(before) != 1 or len(before) != len(after):
        raise ValueError('one equal-length selected mode')
    selected = config.replace(before, after, 1)
    recipe.validate('wifi-topology-progress', selected.decode())
    offset = None
    for i in range(17):
        row = bundle[16 + 80 * i:96 + 80 * i]
        if row[:64].split(b'\0', 1)[0] == b'init.conf':
            offset, size = struct.unpack_from('<QQ', row, 64)
            if size != len(selected):
                raise ValueError('configuration range')
    if offset is None:
        raise ValueError('configuration member')
    result = bytearray(bundle)
    result[offset:offset + len(selected)] = selected
    changes = [offset + i for i, (a, b) in enumerate(zip(config, selected)) if a != b]
    if len(changes) != 8 or sha(result) != EXPECTED_BUNDLE:
        raise ValueError('exact eight-byte paired control')
    output = checker.members(result)
    if any(output[name] != payload for name, payload in parts.items() if name != 'init.conf'):
        raise ValueError('nonmode payload changed')
    m = copy.deepcopy(manifest)
    cohort = copy.deepcopy(m['cohorts']['wifi-passive1-progress'])
    cohort.update(bundle={'bytes': len(result), 'sha256': sha(result)}, config=selected.decode(),
                  config_sha256=sha(selected), **recipe.diagnostic_contract('wifi-topology-progress'))
    cohort['members']['init.conf'] = {'bytes': len(selected), 'sha256': sha(selected)}
    m['cohorts'] = {'wifi-topology-progress': cohort}
    m['assembly_source'] = assembly_source
    m['compiled_payload_source'] = PAYLOAD_SOURCE
    m['paired_control'] = dict(reference='Native82', selected_mode='cold-topology-progress',
                              reference_mode='cold-passive1-progress', changed_bundle_offsets=changes,
                              changed_bundle_bytes=8, Image_and_all_actors_identical=True,
                              base_data_boot_epoch_table_padding_identical=True,
                              collector='Use unchanged timed collector; actual Native82 orchestration and remote transport hashes are recorded in investigation receipts.',
                              discriminator='Whether topology-only mode under the same collector yields phase/progress evidence; does not by itself identify Native82 reached phase or cause.')
    m['continuation_contract'] = dict(mode='cold-topology-progress', selected_prefix=['BEGIN', 'CHECK', 'TOPOLOGY'],
                                    binding='same exact Process/Resource/slot/epoch; returned watermarks merged before later caller clocks/access/success',
                                    expected_final_wrappers=dict(CR4=[0x21, 0], D11_0=[0, 1], D11_1=[0, 1], D11_2=[0, 1]),
                                    prerequisite='fresh exact complete190-word topology plus byte-identical190-word reread; all16TCR0/TTBR0/enables0xffff and upstream guards retained per operation',
                                    expected_kernel_phase=4, expected_user_phase='ColdTopologyQualified',
                                    one_attempt=True, original_absolute_deadline_retained=True, max_run_ns=2_000_000_000,
                                    stop_before_Passive1=True, core_stores=0,
                                    failure='Existing sealed retention, no retry/rollback/restoration/renewal; guards and custody unchanged')
    m['timing_limit'] = 'Fresh original absolute2s budget unchanged; topology/observer costs may legitimately refuse. No renewal, retry or inference about Native69/82 cause.'
    m['collector_binding'] = dict(nominal_source='88d2fc140939e5430590d4fcba3b0c9503e9a47b', actual_Native82_source='7b2a101f41c3bf563fd080554e4e637fe379972d', unchanged_first_control=True, script_sha256={'capture-network.py': '3b36c341ca8fff8eb95ad1be804bf31074e937779ce5ccd043767b0fb862bd9e', 'kmsg_transport.py': 'fb9ad8a980e9edcc06ebf2b41c04938041876ba74212a7b7265ae2e4bbdbcc00', 'network-progress.py': '52d34bdffd0399e2f4bc4e87e86f258115d6b93c9cd1a3e5ddf3f0674417768f'}, separate_raw_export_is_not_first_control=True)
    m['physical_acceptance'] = 'Unqualified paired topology-only control; no Native82 phase or cause inferred.'
    m['architectural_premise'] = 'Retained upstream isolation/requester/reset coverage remains an architectural premise; this control does not invoke Passive1/core stores.'
    m['reference_CPU_qualification'] = dict(source=PAYLOAD_SOURCE, scope='Historical exact4b compiled actors/Image CPU controls; not new physical or current raw transport qualification', result=m['CPU_qualification'])
    m['capability_recipe'] = [dict(actor=line.split()[1], command=line, capabilities=[word for word in line.split() if word.startswith('@')]) for line in selected.decode().splitlines() if line.startswith('native ')]
    for name in ('CPU_qualification', 'retained_artifacts', 'retained_consumer'):
        m.pop(name, None)
    m['evidence'] = {}
    return bytes(result), m


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--donor', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--assembly-source', required=True)
    p.add_argument('--qualification', type=Path, required=True)
    a = p.parse_args()
    donor, out, ev = (v.resolve() for v in (a.donor, a.out, a.evidence))
    assert Path.cwd() == ROOT
    assert subprocess.check_output(['git', 'branch', '--show-current'], text=True).strip() == 'webb3/29de41b819'
    assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip() == a.assembly_source
    assert not subprocess.check_output(['git', 'status', '--porcelain'])
    assert donor.is_relative_to(ROOT / 'target') and donor.is_dir()
    assert out.is_relative_to(ROOT / 'target') and not out.exists()
    assert 'results' in ev.parts and 'target' not in ev.parts
    for name, wanted in HASHES.items():
        assert sha((donor / name).read_bytes()) == wanted
    image, bundle = (donor / 'kernel.Image').read_bytes(), (donor / 'wifi-passive1-progress.bundle').read_bytes()
    m = json.loads((donor / 'manifest.json').read_text())
    checker = load('native82_input_checker', HERE / 'check-cold-diagnostic-packet.py')
    input_admission = checker.check(image, bundle, m)
    control, m = assemble(image, bundle, m, a.assembly_source)
    output_admission = checker.check(image, control, m)
    out.mkdir(parents=True)
    ev.mkdir(parents=True, exist_ok=True)
    (out / 'kernel.Image').write_bytes(image)
    (out / 'wifi-topology-progress.bundle').write_bytes(control)
    (ev / 'assembly.json').write_text(json.dumps(dict(assembly_source=a.assembly_source,
        compiled_payload_source=PAYLOAD_SOURCE, source_file_sha256=sha(Path(__file__).read_bytes()),
        donor_files=HASHES, control_bundle_sha256=sha(control), input_admission=input_admission, output_admission=output_admission, **m['paired_control']), indent=2) + '\n')
    qualification = json.loads(a.qualification.resolve().read_text())
    assert qualification['assembly_source'] == a.assembly_source and qualification['passed']
    m['CPU_qualification'] = qualification
    m['retained_consumer'] = 'Root1977 bounded paired topology-only control; retain only3 files until independent checked-copy confirmation. No core retry.'
    m['evidence'] = {str(p.relative_to(ev)): dict(path=str(p), bytes=p.stat().st_size, sha256=sha(p.read_bytes())) for p in sorted(ev.rglob('*')) if p.is_file()}
    (out / 'manifest.json').write_text(json.dumps(m, indent=2) + '\n')
    checker.check(image, control, m)
    print(out)


if __name__ == '__main__':
    main()
