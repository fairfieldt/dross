#!/usr/bin/env python3
"""Repack the graph-only epoch fix and execute the real CPU service path.

No hardware operation. Original packet and Root hardlinks are read-only inputs.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import time

ROOT=Path(__file__).resolve().parents[3]
sys.path[:0]=[str(ROOT/'dross/rv64'),str(Path(__file__).resolve().parent)]
from pack import encode,unpack
from module import compact
from native_elf import inspect


def sha(data):return hashlib.sha256(data).hexdigest()
def filehash(path):return sha(path.read_bytes())
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);result=importlib.util.module_from_spec(spec);spec.loader.exec_module(result);return result


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--old-packet',type=Path,required=True)
    p.add_argument('--work',type=Path,required=True)
    p.add_argument('--out',type=Path,required=True)
    p.add_argument('--evidence',type=Path,required=True)
    p.add_argument('--branch',required=True)
    a=p.parse_args();old=a.old_packet.resolve();work=a.work.resolve();out=a.out.resolve();e=a.evidence.resolve()
    def guard():
        assert Path.cwd().resolve()==ROOT
        assert subprocess.check_output(['git','branch','--show-current'],text=True).strip()==a.branch
    guard();assert not subprocess.check_output(['git','status','--porcelain'],text=True).strip()
    assert work.is_relative_to(ROOT/'target') and not work.exists()
    assert out.is_relative_to(Path.home()/'.local/state/dross/builds') and not out.exists() and out!=old
    assert 'results' in e.parts and not e.exists()
    work.mkdir(parents=True);e.mkdir(parents=True)
    baseline=json.loads((old/'manifest.json').read_text());assert baseline['source']=='f0f45ecbced814611f663b5d835b09d253a68c7a'
    for name,wanted in baseline['composition_binding']['source_hashes'].items():assert filehash(ROOT/name)==wanted,name
    protected=['dross/kernel','dross/abi','dross/user/init','dross/user/rt','dross/desktop/wgpu/src','dross/desktop/native/src']
    assert not subprocess.check_output(['git','diff','--name-only',baseline['source'],'HEAD','--',*protected],text=True).strip()
    image=(old/'kernel.Image').read_bytes();assert sha(image)==baseline['kernel']['sha256']
    packets={};history={};new={}
    for mode in ('verify','cpu','gpu'):
        raw=(old/(mode+'.bundle')).read_bytes();item=baseline['cohorts'][mode];assert sha(raw)==item['sha256']
        parts=unpack(raw);assert set(parts)==set(item['modules'])
        for name,payload in parts.items():assert sha(payload)==item['modules'][name]['sha256']
        before=parts['init.conf'].decode();lines=before.splitlines();removed=0
        for n,line in enumerate(lines):
            if not line.startswith(('native ','native-check ')):continue
            words=line.split();removed+=sum(word.startswith('%boot-epoch=') for word in words)
            lines[n]=' '.join(word for word in words if not word.startswith('%boot-epoch='))
        assert removed==1
        after='\n'.join(lines)+'\n';assert before.replace(' %boot-epoch=$boot-epoch','')==after
        parts['init.conf']=after.encode();packets[mode]=parts
        history[mode]={'original_sha256':sha(raw),'old_configuration_sha256':sha(before.encode()),'new_configuration_sha256':sha(after.encode()),'only_init_conf_changed':True,'removed_epoch_tokens':removed}
    # Private CPU watcher is the sole newly built ELF; no renderer/native actor rebuild.
    fixture=work/'factory-watch';(fixture/'src').mkdir(parents=True)
    (fixture/'src/main.rs').write_bytes((ROOT/'dross/stability/fixtures/graphics_factory_watch.rs').read_bytes())
    (fixture/'Cargo.toml').write_text(f'[workspace]\n[package]\nname="graphics-factory-watch"\nversion="0.1.0"\nedition="2024"\n[dependencies]\ndross-rt={{path="{ROOT}/dross/user/rt"}}\n[profile.release]\npanic="abort"\n')
    (fixture/'build.rs').write_text('fn main(){println!("cargo:rustc-link-arg=-T'+str(ROOT/'dross/user/user.ld')+'");}\n')
    cmd=['cargo','build','--offline','--release','--target','aarch64-unknown-none','--manifest-path',str(fixture/'Cargo.toml'),'--target-dir',str(work/'cargo')]
    with (e/'watcher-build.log').open('wb') as log:subprocess.run(cmd,cwd=ROOT/'dross',stdout=log,stderr=subprocess.STDOUT,check=True)
    (e/'watcher-build-command.json').write_text(json.dumps(cmd,indent=2)+'\n')
    watcher=bytes(compact((work/'cargo/aarch64-unknown-none/release/graphics-factory-watch').read_bytes()));inspect(watcher)
    (e/'watcher.d').write_bytes((work/'cargo/aarch64-unknown-none/release/graphics-factory-watch.d').read_bytes())
    (work/'kernel.Image').write_bytes(image)
    compare=load('epoch_compare',ROOT/'dross/desktop/wgpu/tools/compare-composition.py')
    guests=[]
    for control in (True,False):
        for cpus in (1,4):
            name=('duplicate-control' if control else 'real-cpu-service')+'-'+str(cpus)
            source=packets['verify'] if control else packets['cpu']
            required=['init','unixd','rootfs.tar','oscar-compositionsession','oscar-compositionload']
            variant='oscar-windowd-compute-verify' if control else 'oscar-windowd-compose-cpu';required.append(variant)
            parts={key:source[key] for key in required}
            conf='check-timeout 180000\nchannel seat\n'
            if control:
                parts['graphics-factory-watch']=watcher
                conf+='channel agx\nchannel factory-ready\nchannel factory-quiet\nnative graphics-factory-watch @agx=probe @factory-ready=ready @factory-quiet=quiet %fixture=graphics-factory-watch\nrequire factory-ready 5000 7265616479\n'
            # Use actual kernel-created RAM display metadata. Offset is optional
            # and absent from QEMU's RAM framebuffer description. No GPU owner.
            conf+=f'native-check oscar-compositionsession {1 if control else 0} %mode={"verify" if control else "cpu"}'+(' @+agx=factory' if control else '')+f' @display=display @seat=input @module/{variant}=module/windowd @module/oscar-compositionload=module/client %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'+(' %boot-epoch=$boot-epoch' if control else '')+'\n'
            if control:conf+='require factory-quiet 5000 7175696574\n'
            conf+='reboot\n';parts['init.conf']=conf.encode();parts['entropy.seed']=os.urandom(32);parts['boot-epoch']=b'1794456000'
            bundle=work/(name+'.bundle');bundle.write_bytes(encode(sorted(parts.items())))
            command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','2G','-global','virtio-mmio.force-legacy=false','-device','virtio-gpu-device','-display','none','-append','dross.display=1024x768','-kernel',str(work/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
            guard();started=time.monotonic();output=bytearray();logpath=e/(name+'.log')
            with logpath.open('wb') as log,subprocess.Popen(command,cwd=ROOT,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child:
                sel=selectors.DefaultSelector();sel.register(child.stdout,selectors.EVENT_READ)
                natural=False
                try:
                    while time.monotonic()-started<180:
                        if not sel.select(.1):continue
                        chunk=os.read(child.stdout.fileno(),65536)
                        if not chunk:natural=True;break
                        output.extend(chunk);log.write(chunk);log.flush()
                    else:raise RuntimeError(name+' timeout; saved log')
                    status=child.wait(timeout=2)
                finally:
                    if child.poll() is None:child.kill();child.wait()
                    sel.close()
            text=output.decode(errors='replace');assert natural and status==0 and 'aarch64: shutdown (success)' in text and 'panic on cpu' not in text,text[-3000:]
            row={'name':name,'cpus':cpus,'control':control,'argv':command,'status':status,'natural_exit':natural,'seconds':time.monotonic()-started,'log_sha256':sha(output),'configuration':conf,'bundle_sha256':filehash(bundle),'kernel_sha256':sha(image)}
            if control:
                assert 'cohort supervisor: InvalidArgs' in text
                assert 'factory-watch: real supervisor rejected duplicate epoch with zero CONNECT requests PASS' in text
                assert 'composition session: PASS' not in text and 'composition-csv:' not in text and 'composition workload:' not in text
                row['before_connect_and_children']=True
            else:
                assert 'composition session: PASS mode=cpu' in text
                assert 'oscar-compositionsession exited with Ok(0)' in text
                row['actual_service_path']=compare.read(logpath,'cpu')
            guests.append(row);(e/'guests.json').write_text(json.dumps(guests,indent=2)+'\n');print(name+' PASS',flush=True)
    guard();assert not subprocess.check_output(['git','status','--porcelain'],text=True).strip()
    # New packet directory: never modify old paths, original manifests or hardlinks.
    out.mkdir(parents=True,mode=0o700);(out/'kernel.Image').write_bytes(image)
    for mode,parts in packets.items():
        raw=encode(sorted(parts.items()));path=out/(mode+'.bundle');path.write_bytes(raw)
        readback=path.read_bytes();assert unpack(readback)==parts
        for key,payload in parts.items():
            if payload.startswith(b'\x7fELF'):inspect(payload)
        oldparts=unpack((old/(mode+'.bundle')).read_bytes());assert {k:v for k,v in oldparts.items() if k!='init.conf'}=={k:v for k,v in parts.items() if k!='init.conf'}
        new[mode]={'path':str(path),'sha256':sha(readback),'bytes':len(readback),'module_count':len(parts),'configuration':parts['init.conf'].decode(),'modules':{k:{'sha256':sha(v),'bytes':len(v)} for k,v in parts.items()},'full_readback':True,'all_executable_and_asset_bytes_unchanged':True,'history':history[mode],'runtime_seconds':120}
    head=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip()
    result={'source':head,'branch':a.branch,'graph_only':True,'baseline_source':baseline['source'],'protected_runtime_sources_unchanged':protected,'kernel':{'path':str(out/'kernel.Image'),'sha256':sha(image),'unchanged_normal_image':True},'cohorts':new,'guests':guests,'original_packet':str(old),'original_manifest_sha256':filehash(old/'manifest.json'),'original_bundles_unchanged':history,'composition_binding':baseline['composition_binding'],'native_actors_reused_from_accepted_f0_packet':True,'duplicate_rejection_unchanged':True,'hardware_actions':0,'limitations':['CPU RAM-display/input and actual supervisor/workload qualification; no native GPU, physical display or performance acceptance','Original native56 stable/pixels qualification remains separate; native58 duplicate failure preserved','Root owns new verify/CPU/GPU hardware epochs and old hardlink retirement'],'retained_consumer':'Root corrected native verify/CPU/GPU retries; separate epochs'}
    (out/'manifest.json').write_text(json.dumps(result,indent=2)+'\n');(e/'handoff.json').write_text(json.dumps(result,indent=2)+'\n')
    for path in out.iterdir():path.chmod(0o600)
    print(json.dumps({'source':head,'packet':str(out),'guests':len(guests),'hardware_actions':0}))


if __name__=='__main__':main()
