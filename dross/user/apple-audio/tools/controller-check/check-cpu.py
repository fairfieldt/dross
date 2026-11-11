#!/usr/bin/env python3
"""Run the controller-only audio Engine over ordinary ARM64 RAM."""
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
    for name in ['kernel-handoff', 'work', 'out']:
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
    work.mkdir(parents=True);out.mkdir(parents=True)
    here = Path(__file__).resolve().parent
    cmd=['cargo','build','--offline','--locked','--release','--manifest-path',str(here/'native/Cargo.toml'),'--target','aarch64-unknown-none','--target-dir',str(work/'cargo')]
    env=dict(os.environ,RUSTFLAGS='-C link-arg=-zmax-page-size=4096 -C link-arg=-T'+str(ROOT/'dross/user/user.ld'))
    with(out/'build.log').open('w')as log:
        result=subprocess.run(cmd,env=env,stdout=log,stderr=subprocess.STDOUT)
    assert result.returncode==0
    raw=work/'cargo/aarch64-unknown-none/release/audio-controller-cpucheck'
    sys.dont_write_bytecode=True;sys.path.insert(0,str(ROOT/'dross/rv64'))
    from module import compact
    from pack import pack
    image=work/'audio-controller-cpucheck';image.write_bytes(compact(raw.read_bytes()))
    conf=work/'init.conf';conf.write_text('native-check audio-controller-cpucheck 0\nreboot\n')
    bundle=work/'modules.bundle';pack(bundle,[('init',inputs['init']),('audio-controller-cpucheck',image),('init.conf',conf)],include_entropy=False)
    qemu=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','512M','-kernel',str(inputs['kernel.Image']),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
    start=time.monotonic()
    with(out/'serial.log').open('w')as log:result=subprocess.run(qemu,stdout=log,stderr=subprocess.STDOUT,timeout=45)
    text=(out/'serial.log').read_text();checks={'fixture_pass':'AUDIO CONTROLLER CPU: PASS;'in text,'normal_exit':'audio-controller-cpucheck exited with Ok(0)'in text,'clean_shutdown':'aarch64: shutdown (success)'in text,'no_panic':not any(x in text for x in ['panicked at','panic on cpu','shutdown (failure)'])}
    passed=result.returncode==0 and all(checks.values())
    record={'scope':'Actual ARM64 CPU guest: production controller-only Engine and final store boundary over ordinary RAM. No physical GPIO/PMGR/MMIO, codec, clock, DMA, silence, protection or stop proof.','kernel_handoff_sha256':sha(a.kernel_handoff),'inputs':{n:{'path':str(p),'sha256':sha(p)}for n,p in inputs.items()},'build_command':cmd,'RUSTFLAGS':env['RUSTFLAGS'],'cpu_command':qemu,'checks':checks,'status':result.returncode,'elapsed_seconds':time.monotonic()-start,'fixture_sha256':sha(image),'bundle_sha256':sha(bundle),'passed':passed}
    (out/'result.json').write_text(json.dumps(record,indent=2)+'\n');assert passed,text[-6000:]
    print('PASS native4CPU controller-only Engine and exact/failure ledgers; RAM only')
if __name__ == '__main__': main()
