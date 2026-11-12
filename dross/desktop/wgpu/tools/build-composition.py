#!/usr/bin/env python3
"""Link the private native cohort from cache-local qualified inputs; never run it."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import struct
import shutil
import shlex
import subprocess

ROOT = Path(__file__).resolve().parents[4]
BINS = ('oscar-compositioncheck', 'oscar-compositionload', 'oscar-compositionsession',
        'oscar-windowd-compose-cpu', 'oscar-windowd-compute', 'oscar-windowd-compute-verify',
        'oscar-windowd-damage', 'oscar-windowd-damage-verify', 'oscar-damagecheck',
        'oscar-compositionverifyload', 'oscar-compositionfixed')


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def local(path):
    path = path.resolve()
    assert path.is_relative_to(ROOT/'target'), f'input/output must be under this tree target: {path}'
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cache', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--branch', required=True)
    parser.add_argument('--private-submit-trace', action='store_true', help='link only the bounded native68 trace compositor')
    args = parser.parse_args()
    assert Path.cwd().resolve() == ROOT
    branch = subprocess.check_output(['git', '-C', str(ROOT), 'branch', '--show-current'], text=True).strip()
    assert branch == args.branch, (branch, args.branch)
    cache, out = local(args.cache), local(args.out)
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    original = cache/'coherent-original.json'
    record = json.loads(original.read_text())
    original_roots = {key: record[key] for key in ('build_root', 'qualified_root')}
    record['build_root'] = str(cache/'native-zink')
    record['qualified_root'] = str(cache/'mesa-integration')
    relocated = cache/'coherent-relocated.json'
    relocated.write_text(json.dumps(record, indent=2)+'\n')
    sdk = cache/'mesa-integration/sdk'
    # The receipt qualifies Mesa/C archives. Refresh the private Rust overlay from
    # this source union: older copied SDKs lack current std::os::dross adapters.
    spec = importlib.util.spec_from_file_location('composition_std_prepare', ROOT/'dross/toolchain/prepare.py')
    prepare = importlib.util.module_from_spec(spec); spec.loader.exec_module(prepare)
    prepare.OUT = sdk
    prepare.prepare()
    overlay_flags = prepare.overlay_rustflags()
    # A full cache-local SDK digest supplements the qualified archive checks.
    sdk_files = {str(p.relative_to(sdk)): sha(p) for p in sorted(sdk.rglob('*')) if p.is_file()}
    (evidence/'sdk-sha256.json').write_text(json.dumps(sdk_files, indent=2)+'\n')
    source = subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip()
    if subprocess.check_output(['git', '-C', str(ROOT), 'status', '--porcelain'], text=True):
        raise AssertionError('immutable clean source commit required')
    env = os.environ.copy()
    env.update(DROSS_AGX_MESA_ROOT=str(cache/'mesa-integration'),
               DROSS_HONEYKRISP_ROOT=str(cache/'native-zink'),
               DROSS_HONEYKRISP_RECORD=str(relocated), RUSTC_BOOTSTRAP='1',
               __CARGO_TESTS_ONLY_SRC_ROOT=str(sdk/'rust/library'),
               RUSTFLAGS=f'--check-cfg=cfg(target_os,values("dross")) {overlay_flags} -C link-arg=-T{ROOT}/dross/user/user.ld',
               DROSS_SOURCE_SHA=source, PYTHONDONTWRITEBYTECODE='1')
    command = ['cargo', 'build', '--release', '--manifest-path', str(ROOT/'dross/desktop/Cargo.toml'),
               '-p', 'oscar-wgpu', '--message-format=json-render-diagnostics', '--target', str(sdk/'aarch64-unknown-dross.json'),
               '--target-dir', str(out), '-Zjson-target-spec', '-Zbuild-std=std,panic_abort',
               '-Zbuild-std-features=compiler-builtins-mem', '-j', '4']
    bins = ('oscar-windowd-damage',) if args.private_submit_trace else BINS
    if args.private_submit_trace:
        command += ['--features', 'private-submit-trace']
    for name in bins:
        command += ['--bin', name]
    with (evidence/'build.log').open('w') as log, (evidence/'cargo-messages.jsonl').open('w') as messages:
        log.write('$ '+' '.join(command)+'\n'); log.flush()
        subprocess.run(command, cwd=ROOT, env=env, stdout=messages, stderr=log, check=True)
    assert subprocess.check_output(['git','-C',str(ROOT),'rev-parse','HEAD'],text=True).strip()==source
    assert not subprocess.check_output(['git','-C',str(ROOT),'status','--porcelain'],text=True)
    # Preserve actual Cargo dependency evidence before disposable build outputs
    # disappear. Input hashes include generated source without archiving it.
    depdir=evidence/'depinfo'; depdir.mkdir(exist_ok=True)
    dependencies={}
    for dep in sorted(out.rglob('*.d')):
        relative=dep.relative_to(out)
        dst=depdir/relative;dst.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(dep,dst)
        text=dep.read_text().replace('\\\n',' ')
        first=text.splitlines()[0] if text else ''
        if ': ' not in first: continue
        for name in shlex.split(first.split(': ',1)[1]):
            path=Path(name)
            if not path.is_absolute(): path=ROOT/path
            path=path.resolve()
            # No build input may fall through a stale copied symlink to Root.
            if '/target/' in str(path):
                assert path.is_relative_to(ROOT/'target'), f'external target dependency: {path}'
            if path.is_file() and str(path) not in dependencies:
                row={'sha256':sha(path),'bytes':path.stat().st_size}
                if path.is_relative_to(ROOT) and not path.is_relative_to(ROOT/'target'):
                    rel=path.relative_to(ROOT)
                    blob=subprocess.run(['git','-C',str(ROOT),'rev-parse',f'{source}:{rel}'],capture_output=True,text=True)
                    if blob.returncode==0: row['git_blob']=blob.stdout.strip()
                dependencies[str(path)]=row
    # Fingerprint JSON and rustc binary dep-info are evidence, never runtime inputs.
    for fp in sorted(out.rglob('.fingerprint/*/*')):
        if fp.is_file() and (fp.suffix=='.json' or fp.name.startswith('dep-')):
            dst=depdir/fp.relative_to(out);dst.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(fp,dst)
    plans=[]
    for plan in out.rglob('honeykrisp-link-plan.json'):
        dst=depdir/plan.relative_to(out);dst.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(plan,dst)
        plans.append(str(dst.relative_to(evidence)))
    assert dependencies and plans,'actual Cargo depinfo and qualified native link plan required'
    (evidence/'dependency-inputs.json').write_text(json.dumps(dependencies,indent=2)+'\n')
    (evidence/'tool-versions.json').write_text(json.dumps({tool:subprocess.check_output(command,text=True) for tool,command in {
        'rustc':['rustc','-vV'],'cargo':['cargo','-vV'],'zig':['zig','version']}.items()},indent=2)+'\n')
    objcopy = '/opt/homebrew/opt/llvm@20/bin/llvm-objcopy'
    handoff = out/'bin'; handoff.mkdir(exist_ok=True)
    artifacts = {}
    for name in bins:
        full = out/'aarch64-unknown-dross/release'/name
        dst = handoff/name
        subprocess.run([objcopy, '--strip-debug', str(full), str(dst)], check=True)
        data = dst.read_bytes()
        assert data[:6] == b'\x7fELF\x02\x01'
        assert struct.unpack_from('<HH', data, 16) == (2, 183), 'static AArch64 ET_EXEC required'
        offset = struct.unpack_from('<Q', data, 32)[0]
        size, count = struct.unpack_from('<HH', data, 54)
        kinds = [struct.unpack_from('<I', data, offset+i*size)[0] for i in range(count)]
        assert 2 not in kinds and 3 not in kinds, 'no dynamic/interpreter segment allowed'
        assert source.encode() in data, f'missing source stamp: {name}'
        artifacts[name] = {'source_stamp_present':True, 'path': str(dst), 'sha256': sha(dst), 'bytes': len(data),
                           'entry': struct.unpack_from('<Q', data, 24)[0], 'program_header_types': kinds}
    (evidence/'link-manifest.json').write_text(json.dumps({
        'source': source, 'branch': branch, 'hardware_operations': 0,
        'private_submit_trace': args.private_submit_trace,
        'coherent_original_sha256': sha(original), 'coherent_relocated_sha256': sha(relocated),
        'original_roots': original_roots, 'relocated_roots': {key: record[key] for key in original_roots},
        'sdk_manifest_sha256': sha(evidence/'sdk-sha256.json'), 'command': command,
        'dependency_inputs_sha256':sha(evidence/'dependency-inputs.json'),
        'cargo_messages_sha256':sha(evidence/'cargo-messages.jsonl'),
        'depinfo_files':{str(p.relative_to(depdir)):sha(p) for p in sorted(depdir.rglob('*')) if p.is_file()},
        'native_link_plans':plans,
        'environment': {k: env[k] for k in ('DROSS_AGX_MESA_ROOT', 'DROSS_HONEYKRISP_ROOT',
            'DROSS_HONEYKRISP_RECORD', '__CARGO_TESTS_ONLY_SRC_ROOT', 'RUSTFLAGS', 'DROSS_SOURCE_SHA')},
        'artifacts': artifacts}, indent=2)+'\n')
    print(f'Linked {len(artifacts)} native cohort binaries; no execution. Manifest: {evidence}/link-manifest.json')


if __name__ == '__main__':
    main()
