#!/usr/bin/env python3
"""CPU-only production-init qualification; never produces a physical packet."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import selectors
import subprocess
import tarfile
import time

PIN = 'ed45229b92585cfcc6634ee1b7a44a930bdffe38'
CASES = ['no-request-control', 'requester-positive-spy', 'requester-no-request-spy', 'positive', 'readiness-eof', 'readiness-timeout', 'dead-smc', 'dead-power',
         'dead-control', 'missing-power', 'checked-exit', 'failed-require',
         'unsupported-agx', 'unsupported-usb', 'unsupported-fsd', 'extra-authority', 'ordinary-exit']

def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    result = importlib.util.module_from_spec(spec); spec.loader.exec_module(result)
    return result

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source-commit', default=PIN,
                        help='production Git commit to export; defaults to the immutable restart proposal')
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--cases', nargs='+', choices=CASES, default=CASES)
    parser.add_argument('--cpus', nargs='+', type=int, choices=[1, 4], default=[1, 4])
    parser.add_argument('--kernel-mode', choices=['normal', 'restart-qualification'], default='normal')
    parser.add_argument('--candidate-build', type=Path, help='verified native candidate under this checkout target; use its exact init/powerd/requester ELFs in CPU guests')
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[4]
    production_commit = subprocess.check_output(
        ['git', 'rev-parse', '--verify', args.source_commit + '^{commit}'], cwd=repo, text=True).strip()
    work, evidence = args.work.resolve(), args.evidence.resolve()
    if not work.is_relative_to(repo/'target'):
        parser.error('work must be under this checkout target/')
    evidence.mkdir(parents=True, exist_ok=False)
    work.mkdir(parents=True, exist_ok=True)
    source = work/'projection'
    if not source.exists():
        source.mkdir()
        child = subprocess.Popen(['git', 'archive', production_commit, 'dross', 'driver'], cwd=repo, stdout=subprocess.PIPE)
        with tarfile.open(fileobj=child.stdout, mode='r|') as archive:
            archive.extractall(source, filter='data')
        if child.wait(): raise RuntimeError('git archive failed')
    # Verify the whole projection against immutable Git, including init sources.
    listing = subprocess.check_output(['git', 'ls-tree', '-rz', production_commit, 'dross', 'driver'], cwd=repo)
    identities = {}
    for entry in listing.split(b'\0'):
        if not entry: continue
        meta, name = entry.split(b'\t'); mode, kind, blob = meta.split()
        if kind != b'blob': continue
        path = source/os.fsdecode(name)
        data = path.read_bytes()
        assert hashlib.sha1(b'blob '+str(len(data)).encode()+b'\0'+data).hexdigest() == blob.decode(), str(path)
        identities[os.fsdecode(name)] = sha(path)
    fixture = repo/'dross/user/powerd/fixtures/init_restart_native.rs'
    crate = work/'fixture'; (crate/'src').mkdir(parents=True, exist_ok=True)
    (crate/'src/main.rs').write_bytes(fixture.read_bytes())
    (crate/'Cargo.toml').write_text(f'''[package]
name="init-restart-cpu-only"
version="0.1.0"
edition="2024"
[workspace]
[dependencies]
dross-rt={{path="{source/'dross/user/rt'}"}}
dross-abi={{path="{source/'dross/abi'}"}}
powerd={{path="{source/'dross/user/powerd'}",default-features=false}}
apple-smc={{path="{source/'dross/user/apple-smc'}",default-features=false}}
[profile.release]
panic="abort"
debug=0
''')
    (crate/'build.rs').write_text(f'''fn main() {{ println!("cargo:rustc-link-arg=-T{source/'dross/user/user.ld'}"); }}\n''')
    manifest = {'production_commit': production_commit, 'production_sources': identities,
                'fixture_sha256':sha(fixture), 'runner_sha256':sha(Path(__file__)),
                'kernel_mode':args.kernel_mode, 'production_source_changes': [], 'physical_eligible':False, 'hardware_actions':0,
                'synthetic_inputs': {
                    'bootstrap':'Child init receives apple-smc-chip=33042 and apple-smc-board=apple,j413 from this CPU fixture, not the kernel.',
                    'smc':'module/apple-smc replaced by labelled fixed command Source plus production restart::Service; mailbox is a reporting Channel, sram/gpio are inert Notify objects.',
                    'dead_power':'Only dead-power substitutes the powerd executable with a ready-then-exit peer.',
                    'dead_control':'Only dead-control substitutes the requester with an immediately exiting peer.',
                    'unsupported':'AGX/USB/FSD module names map to an inert fixture executable, never hardware owners.',
                    'system':'QEMU System granted to production init so an unexpected System.exit terminates the guest before the required PASS marker.',
                    'cleanup':'Observer System.exit only after PASS; ordinary-exit deliberately exercises unmodified production System.exit.'},
                'commands':[], 'guests':[]}
    def save(): (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    def run(name, command, env=None):
        started=time.monotonic();log=evidence/(name+'.log')
        with log.open('w') as out:
            status=subprocess.run(command,cwd=source/'dross',env={**os.environ, **(env or {})},stdout=out,stderr=subprocess.STDOUT).returncode
        manifest['commands'].append({'name':name,'command':command,'env':env or {},'status':status,'seconds':time.monotonic()-started,'log_sha256':sha(log)})
        save();print(name,status,flush=True)
        if status: print(log.read_text()[-14000:]);raise SystemExit(status)
    common=['--offline','--locked','--target-dir',str(work/'cargo')]
    run('host',['cargo','test',*common,'-p','powerd','-p','apple-smc','--lib','--no-default-features'])
    run('native',['cargo','build',*common,'--release','--target','aarch64-unknown-none','-p','init','-p','powerd'])
    run('fixture-lock',['cargo','generate-lockfile','--offline','--manifest-path',str(crate/'Cargo.toml')])
    run('fixture',['cargo','build',*common,'--release','--target','aarch64-unknown-none','--manifest-path',str(crate/'Cargo.toml')])
    request_crate=source/'dross/user/powerd/tools/restartcheck/Cargo.toml'
    run('requester',['cargo','build',*common,'--release','--target','aarch64-unknown-none','--manifest-path',str(request_crate),'--features','native','--bin','power-restartcheck'])
    for target in ['riscv64gc-unknown-none-elf','x86_64-unknown-none']:
        run(target,['cargo','check',*common,'--target',target,'-p','init','-p','powerd','-p','apple-smc'])
    inputs=work/'inputs';inputs.mkdir(exist_ok=True)
    compact=module('init_restart_compact',source/'dross/rv64/module.py').compact
    binaries={}
    for name in ['init','powerd','power-restartcheck','init-restart-cpu-only']:
        raw=work/'cargo/aarch64-unknown-none/release'/name
        path=inputs/name;path.write_bytes(compact(raw.read_bytes()));binaries[name]=path
    if args.candidate_build:
        candidate=args.candidate_build.resolve()
        if not candidate.is_relative_to(repo/'target'):parser.error('candidate-build must be under this checkout target/')
        candidate_manifest=candidate/'qualification.json'
        native=json.loads(candidate_manifest.read_text())
        assert native['passed'] and native['source_commit']==production_commit and native['sources']==identities
        identity=module('init_candidate_admission',source/'dross/aarch64/apple/restart_qualification.py')
        identity.admit(candidate/'restart-qualification.Image',candidate/'restart-qualification.bundle',candidate_manifest,0)
        for name in ['init','powerd','power-restartcheck']:
            path=candidate/'inputs'/name
            assert sha(path)==native['modules'][name] and compact(path.read_bytes())==path.read_bytes(),name
            binaries[name]=path
        manifest['native_candidate']={'manifest_sha256':sha(candidate_manifest),'source_commit':production_commit,'exact_modules':{name:sha(binaries[name]) for name in ['init','powerd','power-restartcheck']},'scope':'Actual candidate executable bytes; raw SMC is still replaced by explicit CPU model, never MMIO.'}
    run('kernel',['cargo','build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none-softfloat','-p','dross', *(['--features','apple-restart-qualification'] if args.kernel_mode=='restart-qualification' else [])],{'DROSS_A64_INIT':str(binaries['init-restart-cpu-only'])})
    image=inputs/'kernel.Image'
    run('image',['python3',str(source/'dross/aarch64/image.py'),str(work/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)])
    manifest['artifacts']={name:{'sha256':sha(path),'physical_eligible':False} for name,path in {**binaries,'kernel.Image':image}.items()}
    manifest['generated_fixture_sources']={str(p.relative_to(crate)):sha(p) for p in crate.rglob('*') if p.is_file()}
    pack=module('init_restart_pack',source/'dross/rv64/pack.py').pack
    for case in args.cases:
        casefile=inputs/'case';casefile.write_text(case)
        bundle=inputs/(case+'.bundle')
        pack(bundle,[('init',binaries['init-restart-cpu-only']),('production-init',binaries['init']),
             ('powerd',binaries['powerd']),('requester',binaries['power-restartcheck']),
             ('model',binaries['init-restart-cpu-only']),('case',casefile)],include_entropy=False)
        for cpus in args.cpus:
            command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','1G',
                     '-kernel',str(image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
            output=bytearray();started=time.monotonic();log=evidence/f'{case}-{cpus}.log'; inhibited_at=None; retained=False
            with subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child, log.open('wb') as out:
                selector=selectors.DefaultSelector();selector.register(child.stdout,selectors.EVENT_READ)
                try:
                    while time.monotonic()-started<12:
                        if selector.select(.1):
                            data=os.read(child.stdout.fileno(),65536)
                            if data:
                                output.extend(data);out.write(data);out.flush()
                                if args.kernel_mode=='restart-qualification' and b'restart qualification: power.off inhibited; retained' in output and inhibited_at is None:
                                    inhibited_at=time.monotonic()
                            elif child.poll() is not None: break
                        if child.poll() is not None: break
                        if inhibited_at is not None and time.monotonic()-inhibited_at>=.5:
                            retained=True;break
                finally:
                    exited_without_host = child.poll() is not None
                    if child.poll() is None: child.terminate()
                    try: status=child.wait(timeout=3)
                    except subprocess.TimeoutExpired:child.kill();status=child.wait()
                    selector.close()
            text=output.decode(errors='replace')
            expected=(f'init CPU: {case} PASS;' if case!='ordinary-exit' else 'system: exit requested by production-init with code 0')
            if args.kernel_mode=='restart-qualification' and case=='ordinary-exit':
                expected='restart qualification: power.off inhibited; retained'
            checks={'verdict':expected in text,'exit0':exited_without_host and status==0 if args.kernel_mode=='normal' else retained and not exited_without_host and status in [-15,0],'no_kernel_panic':'panic on cpu' not in text,
                    'no_early_child_system_exit':case=='ordinary-exit' or 'system: exit requested by production-init' not in text}
            checks['normal_identity'] = ('DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1' in text) == (args.kernel_mode=='normal')
            if args.kernel_mode=='restart-qualification':
                checks['qualification_identity']='DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED' in text
                checks['kernel_exit_inhibited']='restart qualification: power.off inhibited; retained' in text
                checks['host_terminated_retained_guest']=retained
            checks['no_unexpected_userspace_panic'] = case == 'extra-authority' or 'panic:' not in text
            if case in ['readiness-eof', 'readiness-timeout', 'unsupported-agx', 'unsupported-usb', 'unsupported-fsd']:
                checks['inventory_refusal'] = 'restart client: Ok(Reply { status: Unsupported, epoch: 1 })' in text
                checks['coordinator_retained'] = 'terminal request consumed; no completion or sleep proof; custody retained' in text
            if case == 'dead-smc':
                checks['dead_process_refusal'] = 'restart client: Ok(Reply { status: Busy, epoch: 1 })' in text
            if case == 'dead-power':
                checks['control_transport_refusal'] = 'restart client: Err(PeerClosed)' in text
            if case == 'missing-power':
                checks['missing_image_timeout'] = 'restart client: Err(TimedOut)' in text and 'init.conf: no module powerd' in text
            if case == 'dead-control':
                checks['control_peer_exited'] = 'substituted control peer early exit' in text
            if case in ['checked-exit','failed-require']:
                checks['checked_exit_park']='init: terminal authority active; unchecked exit refused; custody retained' in text
            if case=='no-request-control':
                checks['actual_requester_control_mode']='restart client: no-request control; channel retained' in text
                checks['zero_model_commands']='model ledger=[]' in text and 'fixed MODEL SMC retained' not in text
                checks['no_inventory_or_coordinator_transition']='terminal inventory status=' not in text and 'powerd: terminal status=' not in text
            if case in ['requester-positive-spy','requester-no-request-spy']:
                checks['actual_requester_retained']='actual requester retained;' in text
                checks['control_ipc_count']=f'control IPC messages={int(case=="requester-positive-spy")}; peer open; no synthesized reply' in text
            if case=='positive':
                checks['command_ack']='status: CommandAcknowledged' in text
                checks['model_retained']='fixed MODEL SMC retained after 3 commands' in text
            manifest['guests'].append({'case':case,'cpus':cpus,'host_terminated_retained_guest':retained,'exited_without_host_termination':exited_without_host,'command':command,'bundle_sha256':sha(bundle),'checks':checks,'status':status,'seconds':time.monotonic()-started,'log_sha256':sha(log)})
            save();print(case,cpus,checks,flush=True)
            if not all(checks.values()):print(text[-18000:]);raise SystemExit(1)
    manifest['production_source_changes']=[name for name,digest in identities.items() if sha(source/name)!=digest]
    assert not manifest['production_source_changes']
    manifest['passed']=True;save()

if __name__=='__main__': main()
