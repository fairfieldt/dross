#!/usr/bin/env python3
"""Prepare separate native graphics epochs from owned inputs. Never access hardware.

Root is the sole named consumer of retained Image/bundles. Baseline private keys
stay in the unchanged accepted root archive and are never printed or extracted.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shlex
import shutil
import struct
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(ROOT/'dross/rv64'), str(Path(__file__).resolve().parent)]
from module import compact
from pack import encode, unpack
from native_elf import inspect

NATIVE = ('init','unixd','fsd','serviced','apple-usbd','apple-smc','apple-mtp','apple-watchdog','apple-agxd','apple-agx-run','unix-netd')
COMPOSITION = ('oscar-compositioncheck','oscar-compositionload','oscar-compositionsession','oscar-windowd-compose-cpu','oscar-windowd-compute','oscar-windowd-compute-verify')
MODES = ('stable-vm','pixels','verify','cpu','gpu')


def sha(data):return hashlib.sha256(data).hexdigest()
def filehash(path):return sha(path.read_bytes())


def configuration(original, mode):
    if mode not in MODES:raise ValueError('unknown cohort')
    lines=[]
    for line in original.splitlines():
        if line.startswith(('native oscar-session ','native oscar-launcher ','require sessiondone ')) or line=='reboot':continue
        if line.startswith('native fsd '):line=line.replace(' %writable=1','')
        if line.startswith('native apple-watchdog ') and mode in ('stable-vm','pixels'):
            line=line.replace('%seconds=$apple-watchdog-seconds','%seconds=0')
        lines.append(line)
    if mode!='cpu':lines.insert(0,'channel agx')
    if mode=='stable-vm':
        lines.append('native apple-agxd @hardware/apple-agx=hardware %mode=client-vm-check')
    else:
        if mode!='cpu':lines.append('native apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve')
        if mode=='pixels':
            lines.append('native-check apple-agx-run 0 @+agx=factory @module/oscar-compositioncheck=image %child=oscar-compositioncheck %timeout-ms=45000')
        else:
            image={'verify':'oscar-windowd-compute-verify','cpu':'oscar-windowd-compose-cpu','gpu':'oscar-windowd-compute'}[mode]
            factory='' if mode=='cpu' else ' @+agx=factory'
            lines.append(f'native-check oscar-compositionsession 0 %mode={mode}{factory} @display=display @seat=input @module/{image}=module/windowd @module/oscar-compositionload=module/client %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %offset=$display-offset')
    # Never ask init to tear down an unsupported whole-owner graph after a test.
    lines.append('sleep 604800000')
    text='\n'.join(lines)+'\n'
    assert all(not word.startswith('%boot-epoch=') for line in text.splitlines() if line.startswith(('native ', 'native-check ')) for word in line.split()), 'init supplies the epoch exactly once'
    assert '%writable=1' not in text and '\nreboot\n' not in text and 'require sessiondone' not in text
    assert text.count('native apple-agxd ') == (0 if mode=='cpu' else 1)
    assert 'native oscar-session ' not in text and 'native oscar-launcher ' not in text
    assert all(text.count('native '+name+' ')==1 for name in ('apple-usbd','apple-smc','apple-mtp','apple-watchdog','fsd','unix-netd'))
    assert '5427c868-97ce-40d8-8ada-0cab94b35735' in text and '%partition=2' in text
    assert '%ip=192.168.0.206 %prefix=24 %gateway=192.168.0.1 %dns-server=192.168.0.1' in text
    assert 'dropbear -F -s -p 192.168.0.206:22' in text and '/usr/bin/kmsg' in text
    if mode=='stable-vm':assert text.count('%mode=client-vm-check')==1 and '%mode=serve' not in text
    return text


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--work',type=Path,required=True)
    p.add_argument('--evidence',type=Path,required=True)
    p.add_argument('--branch',required=True)
    a=p.parse_args();work=a.work.resolve();e=a.evidence.resolve()
    def guard():
        assert Path.cwd().resolve()==ROOT
        assert subprocess.check_output(['git','branch','--show-current'],text=True).strip()==a.branch
    guard()
    assert work.is_relative_to(ROOT/'target') and work.exists()
    assert 'results' in e.parts and 'target' not in e.parts and not e.exists()
    assert not subprocess.check_output(['git','status','--porcelain'],text=True).strip(), 'clean source required'
    e.mkdir(parents=True)
    before={os.fsdecode(n):filehash(ROOT/os.fsdecode(n)) for n in subprocess.check_output(['git','ls-files','-z']).split(b'\0') if n and (ROOT/os.fsdecode(n)).is_file()}
    commands=[];cargo=work/'cargo';kernel_cargo=work/'kernel-cargo'
    def run(name,argv,cwd=ROOT/'dross',extra=None):
        guard();env=dict(os.environ,CARGO_INCREMENTAL='0',CARGO_TARGET_DIR=str(cargo));env.update(extra or {})
        with (e/(name+'.log')).open('wb') as log:status=subprocess.run(list(map(str,argv)),cwd=cwd,env=env,stdout=log,stderr=subprocess.STDOUT).returncode
        commands.append({'name':name,'argv':list(map(str,argv)),'cwd':str(cwd),'extra_env':extra or {},'status':status});(e/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
        if status:raise RuntimeError(name+' failed; saved log')
    common=['--offline','--locked','--release','--target','aarch64-unknown-none']
    command=['cargo','build',*common]
    for package in ('init','dross-unixd','fsd','dross-serviced','apple-usbd','apple-smc','apple-mtp','apple-watchdog','apple-agxd'):command+=['-p',package]
    run('native-build',command)
    run('network-build',['cargo','build',*common,'-p','oscar-netd','--bin','unix-netd','--target-dir',work/'network-cargo'],cwd=ROOT/'dross/netstack3')
    raw={name:cargo/'aarch64-unknown-none/release'/name for name in NATIVE if name!='unix-netd'}
    raw['unix-netd']=work/'network-cargo/aarch64-unknown-none/release/unix-netd'
    base=work/'base-cache';base_record=json.loads((base/'manifest.json').read_text())
    for name,item in base_record['modules'].items():assert filehash(base/name)==item['sha256'],name
    # Hosted programs in the accepted archive speak the unchanged Linux adapter.
    compatible=subprocess.check_output(['git','diff','--name-only',base_record['source'],'HEAD','--','dross/user/unixd/src/compat'],text=True).splitlines()
    assert not compatible,compatible
    component=json.loads((work/'composition-cache/cache.json').read_text())
    for name in COMPOSITION:
        path=work/'composition-cache'/name;assert filehash(path)==component['artifacts'][name]['sha256'];raw[name]=path
    for name,digest in component['source_hashes'].items():assert filehash(ROOT/name)==digest,name
    modules={};elf={};depinfo={}
    def dependencies(name,path):
        text=path.read_text();line=text.split('\n\n',1)[0].replace('\\\n',' ');assert ': ' in line
        records={}
        for token in shlex.split(line.split(': ',1)[1]):
            item=Path(token)
            if not item.is_absolute():item=ROOT/'dross'/item
            item=item.resolve();assert item.exists(),str(item)
            assert item.is_relative_to(ROOT) or item.is_relative_to(Path.home()/'.cargo') or item.is_relative_to(Path.home()/'.rustup'),str(item)
            key=str(item.relative_to(ROOT)) if item.is_relative_to(ROOT) else str(item)
            if item.is_dir():
                # Cargo rerun-if-changed may name a C source directory. Bind its
                # actual contents as well as retaining the original depfile.
                contents={str(child.relative_to(item)):filehash(child) for child in sorted(item.rglob('*')) if child.is_file()}
                records['directory:'+key]=contents
            else:
                records[key]=filehash(item)
        assert records
        (e/(name+'.d')).write_text(text)
        depinfo[name]={'depfile_sha256':filehash(path),'inputs':records}
    for name,path in raw.items():
        original=path.read_bytes();check=inspect(original);data=bytes(compact(original));packed=inspect(data)
        assert [{k:v for k,v in row.items() if k!='sha256'} for row in check['loads']]==[{k:v for k,v in row.items() if k!='sha256'} for row in packed['loads']] # compact also checks every load byte except cleared section-header fields
        modules[name]=data;elf[name]={'raw':check,'packed':packed}
        if name in NATIVE:dependencies(name,path.with_suffix('.d'))
    modules['rootfs.tar']=(base/'rootfs.tar').read_bytes();modules['tpmtfw-j413.bin']=(base/'tpmtfw-j413.bin').read_bytes()
    compact_init=work/'production-init.elf';compact_init.write_bytes(modules['init'])
    run('kernel-normal',['cargo','build','--offline','--locked','--release','--target','aarch64-unknown-none-softfloat','-p','dross','--no-default-features','--target-dir',kernel_cargo],extra={'DROSS_A64_INIT':str(compact_init),'RUSTFLAGS':'-C link-arg=-zmax-page-size=4096'})
    kernel=kernel_cargo/'aarch64-unknown-none-softfloat/release/dross';dependencies('kernel',kernel.with_suffix('.d'))
    fingerprints=[json.loads(path.read_text()) for path in kernel_cargo.rglob('bin-dross.json')];assert fingerprints and all(json.loads(row['features'])==[] for row in fingerprints)
    run('kernel-image',['python3','-B','aarch64/image.py',kernel,work/'kernel.Image'])
    assert (work/'kernel.Image').read_bytes().count(modules['init'])==1
    out=work/'handoff';assert not out.exists();out.mkdir();shutil.copyfile(work/'kernel.Image',out/'kernel.Image')
    records={};base_modules={name:modules[name] for name in NATIVE if name not in ('apple-agxd','apple-agx-run')}
    base_modules.update({name:modules[name] for name in ('rootfs.tar','tpmtfw-j413.bin')})
    for mode in MODES:
        selected=dict(base_modules)
        if mode!='cpu':selected['apple-agxd']=modules['apple-agxd']
        names={'stable-vm':(),'pixels':('apple-agx-run','oscar-compositioncheck'),'verify':('oscar-compositionsession','oscar-compositionload','oscar-windowd-compute-verify'),'cpu':('oscar-compositionsession','oscar-compositionload','oscar-windowd-compose-cpu'),'gpu':('oscar-compositionsession','oscar-compositionload','oscar-windowd-compute')}[mode]
        selected.update({name:modules[name] for name in names})
        config=configuration((base/'init.conf').read_text(),mode);selected['init.conf']=config.encode()
        # Seedless packets: the real loader supplies fresh per-boot entropy/time.
        bundle=encode(sorted(selected.items()));assert unpack(bundle)==selected
        path=out/(mode+'.bundle');path.write_bytes(bundle)
        count=len(selected);records[mode]={'path':str(path),'sha256':sha(bundle),'bytes':len(bundle),'modules':{name:{'sha256':sha(data),'bytes':len(data)} for name,data in selected.items()},'configuration':config,'module_count':count,'startup_accounting':{'boot_modules':count,'outer_apple':count+1,'platform_collection_prior_observation':26,'platform_collection_wire_upper_bound':64,'local_expanded_prior_projection':count+26,'local_expanded_conservative_upper_bound':count+64,'limits':{'module_slots':48,'wire_handles':64,'init_local':128},'physical_boot_count_must_be_observed':True},'runtime_seconds':0 if mode in ('stable-vm','pixels') else 120,'watchdog':'unchanged loader 60s; no feed' if mode in ('stable-vm','pixels') else 'existing feeder only; requested120s plus45s grace then loader60s recovery','retirement':'Separate boot epoch; no whole-owner stop/reclaim/restart claim'}
        assert count<=48 and count+1<=64 and count+64<=128
    # One additional fixture ELF checks every selected module from actual init.
    fixture=work/'entry-fixture';(fixture/'src').mkdir(parents=True)
    (fixture/'src/main.rs').write_bytes((ROOT/'dross/stability/fixtures/graphics_entry.rs').read_bytes())
    (fixture/'Cargo.toml').write_text(f'[workspace]\n[package]\nname="graphics-entry"\nversion="0.1.0"\nedition="2024"\n[dependencies]\ndross-rt={{path="{ROOT}/dross/user/rt"}}\ndross-abi={{path="{ROOT}/dross/abi"}}\nsha2={{version="0.10",default-features=false}}\n[profile.release]\npanic="abort"\n')
    (fixture/'build.rs').write_text('fn main(){println!("cargo:rustc-link-arg=-T'+str(ROOT/'dross/user/user.ld')+'");}\n')
    run('entry-build',['cargo','build','--offline','--release','--target','aarch64-unknown-none','--manifest-path',fixture/'Cargo.toml'])
    entry=bytes(compact((cargo/'aarch64-unknown-none/release/graphics-entry').read_bytes()));inspect(entry)
    selected=dict(modules);selected['graphics-entry']=entry
    grants={name:data for name,data in selected.items() if name not in ('init','graphics-entry')}
    config='native-check graphics-entry 0 %fixture=graphics-module-cpu %count='+str(len(grants))+' '+ ' '.join(f'@module/{name}=module/{name} %bytes/module/{name}={len(data)} %sha/module/{name}={sha(data)}' for name,data in sorted(grants.items()))+'\nreboot\n'
    selected['init.conf']=config.encode();selected['entropy.seed']=os.urandom(32);selected['boot-epoch']=str(int(time.time())).encode()
    bundle=work/'cpu-entry.bundle';bundle.write_bytes(encode(sorted(selected.items())))
    guests=[]
    for cpus in (1,4):
        command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','2G','-kernel',str(out/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
        guard();started=time.monotonic();output=bytearray()
        with (e/f'entry-{cpus}.log').open('wb') as log,subprocess.Popen(command,cwd=ROOT,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child:
            selector=selectors.DefaultSelector();selector.register(child.stdout,selectors.EVENT_READ)
            try:
                while time.monotonic()-started<45:
                    if not selector.select(.1):continue
                    chunk=os.read(child.stdout.fileno(),65536)
                    if not chunk:break
                    log.write(chunk);log.flush();output.extend(chunk)
                else:raise RuntimeError('entry timeout')
                status=child.wait(timeout=2)
            finally:
                if child.poll() is None:child.kill();child.wait()
                selector.close()
        text=output.decode(errors='replace');assert status==0 and 'packed modules with exact SHA256; no hardware grants PASS' in text and 'aarch64: shutdown (success)' in text and 'panic on cpu' not in text,text[-2000:]
        guests.append({'cpus':cpus,'argv':command,'status':status,'log_sha256':sha(output),'seconds':time.monotonic()-started})
    assert before=={name:filehash(ROOT/name) for name in before}
    record={'source':subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),'branch':a.branch,'normal_kernel_features':[],'exact_production_init_embedded_once':True,'kernel':{'path':str(out/'kernel.Image'),'sha256':filehash(out/'kernel.Image'),'bytes':(out/'kernel.Image').stat().st_size},'cohorts':records,'native_elf':elf,'depinfo':depinfo,'composition_binding':component,'source_hashes':before,'hosted_asset_compatibility':{'source':base_record['source'],'rootfs_sha256':sha(modules['rootfs.tar']),'linux_compat_source_changes':compatible,'native_services_freshly_built':list(NATIVE),'unused_desktop_apps_not_packed':True},'guests':guests,'hardware_actions':0,'retained_consumer':'Root immediate stable-VM and16-frame pixel native qualification; separate epochs; subsequent verified CPU/GPU comparison','limitations':['No measured native GPU/composition benefit; experiment only','No ANS/DCP/audio/physical power ownership','No whole-owner stop, table reuse, physical timing or display fence claim','Root owns hardware queue/watchdog/recovery and wired capture'],'cleanup':'Root must report last consumer finished before retained packet removal'}
    (out/'manifest.json').write_text(json.dumps(record,indent=2)+'\n');(e/'handoff.json').write_text(json.dumps(record,indent=2)+'\n')
    print(json.dumps({'source':record['source'],'handoff':str(out),'module_counts':{k:v['module_count'] for k,v in records.items()},'cpu_guests':len(guests),'hardware_actions':0}))


if __name__=='__main__':main()
