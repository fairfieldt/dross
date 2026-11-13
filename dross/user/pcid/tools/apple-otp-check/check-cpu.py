#!/usr/bin/env python3
"""Run EROM/OTP data path, native ldrh and actual hosted RAM export on ARM64."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[5]
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['kernel-handoff', 'unixd', 'work', 'out']:
        parser.add_argument('--'+name, type=Path, required=True)
    a = parser.parse_args();work,out = a.work.resolve(),a.out.resolve()
    if work.exists() or not work.is_relative_to(ROOT/'target'): parser.error('--work must be NEW under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts: parser.error('--out must be NEW persistent results/')
    handoff = json.loads(a.kernel_handoff.read_text());assert handoff['passed']
    inputs = {}
    for name in ['kernel.Image','init']:
        item = handoff['artifacts'][name];path = Path(item['path']).resolve()
        assert path.is_relative_to(ROOT/'target') and sha(path)==item['sha256'] and path.stat().st_size==item['bytes']
        inputs[name] = path
    unixd=a.unixd.resolve()
    assert unixd.is_relative_to(ROOT) and 'target' in unixd.parts and unixd.is_file()
    inputs['unixd']=unixd
    work.mkdir(parents=True);out.mkdir(parents=True)
    here = Path(__file__).resolve().parent
    cmd=['cargo','build','--offline','--locked','--release','--manifest-path',str(here/'native/Cargo.toml'),'--target','aarch64-unknown-none','--target-dir',str(work/'cargo')]
    env=dict(os.environ,RUSTFLAGS='-C link-arg=-zmax-page-size=4096 -C link-arg=-T'+str(ROOT/'dross/user/user.ld'))
    with(out/'build.log').open('w')as log:
        result=subprocess.run(cmd,env=env,stdout=log,stderr=subprocess.STDOUT)
    assert result.returncode==0
    sysroot=Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip())
    linker=sysroot/'lib/rustlib/aarch64-apple-darwin/bin/rust-lld'
    assert linker.is_file()
    export_cmd=['cargo','build','--offline','--locked','--release','--manifest-path',str(here/'Cargo.toml'),'--features','export','--bin','apple-otp-export','--target','aarch64-unknown-linux-musl','--target-dir',str(work/'export-cargo')]
    export_env=dict(os.environ,CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=str(linker),RUSTFLAGS='-C link-self-contained=yes -C target-feature=+crt-static -C relocation-model=static -C link-arg=-no-pie -C link-arg=-zmax-page-size=4096')
    with(out/'export-build.log').open('w')as log:result=subprocess.run(export_cmd,env=export_env,stdout=log,stderr=subprocess.STDOUT)
    assert result.returncode==0,(out/'export-build.log').read_text()
    raw=work/'cargo/aarch64-unknown-none/release/apple-otp-cpucheck'
    sys.dont_write_bytecode=True;sys.path.insert(0,str(ROOT/'dross/rv64'))
    from module import compact
    from pack import pack
    image=work/'apple-otp-cpucheck';image.write_bytes(compact(raw.read_bytes()))
    export_raw=work/'export-cargo/aarch64-unknown-linux-musl/release/apple-otp-export'
    exporter=work/'apple-otp-export';exporter.write_bytes(compact(export_raw.read_bytes()))
    conf=work/'init.conf';conf.write_text('channel snapshot\nstart apple-otp-export @snapshot=snapshot\nnative-check apple-otp-cpucheck 0 @snapshot=snapshot\nreboot\n')
    bundle=work/'modules.bundle';pack(bundle,[('init',inputs['init']),('unixd',unixd),('apple-otp-export',exporter),('apple-otp-cpucheck',image),('init.conf',conf)],include_entropy=False)
    qemu=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','512M','-kernel',str(inputs['kernel.Image']),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
    start=time.monotonic()
    with(out/'serial.log').open('w')as log:result=subprocess.run(qemu,stdout=log,stderr=subprocess.STDOUT,timeout=45)
    text=(out/'serial.log').read_text();checks={'fixture_pass':'OTP CPU: PASS;'in text,'actual_prefix_next_word':'OTP CPU: actual ticket40 prefix consumed; next word20 required, no topology/GCI proof PASS'in text,'actual_prefix41_next_word':'OTP CPU: actual ticket41 prefix consumed; next word153 required, no topology/GCI proof PASS'in text,'actual_export_file':'apple-otp-export: private /tmp/dross-wifi-otp/wifi-otp.snapshot saved and read back'in text,'actual_export_parse':'apple-otp-export: DATA COMPLETE EROM_words=11 components=3 OTP_halfwords=368 tuple_parse=OK'in text,'actual_saved_ack':'OTP CPU: actual hosted exporter RAM admission, private file readback and saved ACK PASS'in text,'normal_exit':'apple-otp-cpucheck exited with Ok(0)'in text,'clean_shutdown':'aarch64: shutdown (success)'in text,'no_panic':not any(x in text for x in ['panicked at','panic on cpu','shutdown (failure)'])}
    passed=result.returncode==0 and all(checks.values())
    record={'scope':'Actual ARM64 CPU guest: production complete EROM parser, exact incomplete actual ticket40/41 prefixes stopping at next word20/153 without topology/GCI authority, private frame codec and existing OTP parser over synthetic complete data, identical native ldrh over RAM, and actual static Linux export peer using native bootstrap/channel plus RAM fstatfs, mkdir0700, exclusive file0600, exact file readback and saved ACK. Engine sequencing/faults are qualified by separate host tests. No hardware capability, availability or provenance proof.','kernel_handoff_sha256':sha(a.kernel_handoff),'inputs':{n:{'path':str(p),'sha256':sha(p)}for n,p in inputs.items()},'build_command':cmd,'RUSTFLAGS':env['RUSTFLAGS'],'export_build_command':export_cmd,'export_RUSTFLAGS':export_env['RUSTFLAGS'],'export_linker':str(linker),'cpu_command':qemu,'checks':checks,'status':result.returncode,'elapsed_seconds':time.monotonic()-start,'fixture_sha256':sha(image),'export_sha256':sha(exporter),'bundle_sha256':sha(bundle),'passed':passed}
    (out/'result.json').write_text(json.dumps(record,indent=2)+'\n');assert passed,text[-6000:]
    print('PASS native 4-CPU EROM/OTP data path and actual halfword loads; RAM only')
if __name__ == '__main__': main()
