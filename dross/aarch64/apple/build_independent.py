#!/usr/bin/env python3
"""Build/test the held independent package in this checkout. Never installs or contacts hardware."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
ROOT=Path(__file__).resolve().parents[3]


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--evidence',type=Path,required=True);p.add_argument('--expected-branch',required=True);a=p.parse_args()
    evidence=a.evidence.resolve()
    if evidence.exists():raise ValueError('new evidence directory required')
    evidence.mkdir(parents=True)
    if Path.cwd()!=ROOT or subprocess.check_output(['git','branch','--show-current'],text=True).strip()!=a.expected_branch:raise ValueError('cwd/branch mismatch')
    if subprocess.check_output(['git','status','--porcelain'],text=True).strip():raise ValueError('clean committed source required')
    commands=[];base=dict(os.environ,PYTHONDONTWRITEBYTECODE='1')
    def run(label,argv,extra=None):
        commands.append(dict(label=label,argv=argv,extra=extra or {}));(evidence/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
        with (evidence/(label+'.log')).open('wb') as log:subprocess.run(argv,cwd=ROOT,env=dict(base,**(extra or {})),stdout=log,stderr=subprocess.STDOUT,check=True)
    cargo={'CARGO_TARGET_DIR':str(ROOT/'target/independent-cargo')}
    run('tools',[sys.executable,'dross/aarch64/apple/host-setup.py','--out','dross/target/independent-tools'])
    run('native',['cargo','build','--manifest-path','dross/Cargo.toml','--locked','--release','--target','aarch64-unknown-none','-p','init','-p','dross-unixd','-p','fsd','-p','apple-boot-state','-p','dross-serviced','-p','apple-watchdog','-p','apple-usbd','-p','apple-smc','-p','apple-mtp','-p','apple-ans','-p','powerd','--bins'],cargo)
    packages=['oscar-desktop-native','oscar-launcher','oscar-notepad','oscar-scrawl','oscar-six','oscar-ui-native','oscar-trash','oscar-webb3','oscar-lichess','oscar-chat']
    features=['native','native','app','app','app','native','app','app','app','gui']
    run('desktop',['cargo','build','--manifest-path','dross/desktop/Cargo.toml','--locked','--release','--target','aarch64-unknown-none','--no-default-features',*[arg for name in packages for arg in ('-p',name)],'--features',','.join(f'{n}/{f}' for n,f in zip(packages,features)),'--bins'],dict(CARGO_TARGET_DIR=str(ROOT/'target/independent-desktop'),CC_aarch64_unknown_none=str(ROOT/'dross/desktop/tools/cc-native-aarch64'),AR_aarch64_unknown_none=str(ROOT/'dross/desktop/tools/ar-native')))
    hosted=dict(CARGO_TARGET_DIR=str(ROOT/'target/independent-hosted'),CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld',CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=yes -C target-feature=+crt-static')
    run('hosted',['cargo','build','--manifest-path','dross/desktop/Cargo.toml','--locked','--release','--target','aarch64-unknown-linux-musl','-p','oscar-term','-p','six-run','--features','oscar-term/app,six-run/app','--bins'],hosted)
    run('python',[sys.executable,'dross/user/python/build.py','aarch64'],{'CARGO_BUILD_JOBS':'4'})
    run('doom',['sh','dross/desktop/doom/build-musl.sh'],dict(CARGO_TARGET_DIR=str(ROOT/'target/independent-hosted'),DROSS_LINUX_ARCH='aarch64'))
    run('mesa-headers',[sys.executable,'dross/aarch64/apple/prepare_independent_mesa.py'])
    run('quake',['sh','dross/desktop/quakegl/build-musl.sh'],dict(MESA=str(ROOT/'dross/target/independent-mesa'),MUSL=str(ROOT/'dross/target/independent-mesa/lib/ld-musl-aarch64.so.1'),DROSS_LINUX_ARCH='aarch64'))
    run('netd',[sys.executable,'dross/netstack3/build-netd.py','--arch','aarch64'])
    run('state-host',['cargo','test','--manifest-path','dross/Cargo.toml','-p','dross-rt','--no-default-features','boot_state','--lib'],cargo)
    run('cpu',[sys.executable,'dross/stability/check_independent_cpu.py','--expected-branch',a.expected_branch,'--work','target/independent-cpu-final','--evidence',str(evidence/'cpu')])
    run('rtc',[sys.executable,'dross/aarch64/apple/check_native_rtc.py','--tools','dross/target/independent-tools','--work','target/native-rtc-final','--evidence',str(evidence/'rtc')])
    run('desktop-package',[sys.executable,'dross/aarch64/apple/prepare_independent.py','--inputs','dross/target/independent-inputs','--kernel','target/independent-cpu-final/kernel.Image','--out','dross/target/independent-desktop-packet'])
    run('native-package',[sys.executable,'dross/aarch64/apple/standalone.py','--tools','dross/target/independent-tools','--desktop','dross/target/independent-desktop-packet','--out','dross/target/independent-held'])
    run('loader',[sys.executable,'dross/aarch64/apple/check_payload_loader.py','--tools','dross/target/independent-tools','--package','dross/target/independent-held','--work','target/native-loader-final','--evidence',str(evidence/'loader')])
    print(ROOT/'dross/target/independent-held')

if __name__=='__main__':main()
