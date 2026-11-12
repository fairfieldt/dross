#!/usr/bin/env python3
"""Source/CPU qualification of the fixed restart route; no physical actions."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import struct
import subprocess
import sys
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def elf(data):
    if len(data) < 64 or data[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<HH', data, 16) != (2, 183):
        raise ValueError('not static A64 EXEC')
    offset = struct.unpack_from('<Q', data, 32)[0]
    width, count = struct.unpack_from('<HH', data, 54)
    if width != 56 or count == 0 or offset + width*count > len(data):
        raise ValueError('invalid program headers')
    loads = []
    for n in range(count):
        kind, flags, off, va, pa, size, mem, align = struct.unpack_from('<IIQQQQQQ', data, offset+n*width)
        if kind in (2, 3) or kind == 1 and (flags & 3 == 3 or size > mem or off+size > len(data)):
            raise ValueError('dynamic/interpreter/WX/truncated native ELF')
        if kind == 1:
            loads.append([off, va, pa, size, mem, align, flags])
    if not loads:
        raise ValueError('no load segments')
    return {'entry':struct.unpack_from('<Q', data, 24)[0], 'loads':loads}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--work', type=Path, required=True)
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--references', type=Path, required=True)
    p.add_argument('--kernel-handoff', type=Path, required=True)
    p.add_argument('--kernel-handoff-sha256', required=True)
    a = p.parse_args()
    repo = Path(__file__).resolve().parents[4]
    checkout = next(parent for parent in repo.parents if (parent/'.git').exists()) if not (repo/'.git').exists() else repo
    work, evidence = a.work.resolve(), a.evidence.resolve()
    if not work.is_relative_to(checkout/'target') or work == repo or work.is_relative_to(repo) and not work.is_relative_to(repo/'target'):
        raise SystemExit('build work must be outside source under the same checkout target/')
    work.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=False)
    receipt = a.kernel_handoff.resolve()
    if sha(receipt) != a.kernel_handoff_sha256:
        raise SystemExit('kernel handoff SHA mismatch')
    kernel = json.loads(receipt.read_text())
    if kernel.get('passed') is not True or kernel.get('source_changes_after_build') != [] or kernel.get('source_changes_after_smoke') != [] or kernel.get('physical_actions') is not False:
        raise SystemExit('kernel normal-image/CPU receipt is not qualified')
    entry = kernel['artifacts']['kernel.Image']
    image = Path(entry['path']).resolve()
    if not image.is_relative_to(checkout/'target') or image.stat().st_size != entry['bytes'] or sha(image) != entry['sha256']:
        raise SystemExit('explicit normal kernel image mismatch')
    sources = {str(p.relative_to(repo)):sha(p) for p in repo.rglob('*') if p.is_file() and p.suffix in {'.rs','.toml','.lock','.py','.md','.ld'} and not any(part in {'target','.git','__pycache__'} for part in p.relative_to(repo).parts)}
    refs = {name:sha(a.references/name) for name in ['macsmc-reboot.c','macsmc.c','macsmc.h']}
    manifest = {'source_root':str(repo), 'sources_before':sources, 'references':refs, 'kernel_handoff':str(receipt), 'kernel_handoff_sha256':sha(receipt),
                'kernel_image':entry, 'commands':[], 'physical_power_calls':0, 'scope':'Actual native services/IPC with fixed CPU SMC model; raw SMC adapter is compiled only. CPU guest exit is fixture cleanup, not SMC restart or sleep.'}
    def save():
        (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    def run(name, command, env=None):
        log = evidence/(name+'.log')
        start = time.monotonic()
        with log.open('w') as out:
            status = subprocess.run(command,cwd=repo/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT).returncode
        manifest['commands'].append({'name':name,'argv':command,'environment':env or {},'status':status,'seconds':time.monotonic()-start,'log_sha256':sha(log)})
        save(); print(name,status,flush=True)
        if status:
            print(log.read_text()[-12000:]);raise SystemExit(status)
        return log
    common = ['--offline','--locked','--target-dir',str(work/'cargo')]
    run('host', ['cargo','test',*common,'-p','powerd','-p','apple-smc','--lib','--no-default-features'])
    native_env = {'RUSTFLAGS':'-C link-arg=-zmax-page-size=4096'}
    run('native', ['cargo','build',*common,'--release','--target','aarch64-unknown-none','-p','powerd','-p','apple-smc','-p','init'],native_env)
    for target in ['riscv64gc-unknown-none-elf','x86_64-unknown-none']:
        run(target,['cargo','check',*common,'--target',target,'-p','powerd','-p','apple-smc','-p','init'])
    tool = repo/'dross/user/powerd/tools/restartcheck/Cargo.toml'
    run('fixture-native',['cargo','build',*common,'--manifest-path',str(tool),'--release','--target','aarch64-unknown-none','--features','native','--bin','power-restart-cpu','--bin','power-restartcheck'],native_env)
    rust_log = run('rust-codec',['cargo','run',*common,'--quiet','--manifest-path',str(tool),'--bin','restart-codec-projection'])
    # Compile the pinned Linux command expression and FourCC macro themselves.
    # The tiny userspace shims implement FIELD_PREP/GENMASK only; no Linux PM,
    # transport or SMC result is simulated as a native provenance proof.
    header = (a.references/'macsmc.h').read_text()
    transport = (a.references/'macsmc.c').read_text()
    reboot = (a.references/'macsmc-reboot.c').read_text()
    if not re.search(r'val = SMC_KEY\(rest\);',reboot) or not re.search(r'SMC_KEY\(MBSE\), SMC_KEY\(phra\)',reboot):
        raise SystemExit('pinned restart action selection changed')
    macros = re.findall(r'^#define (?:SMC_MSG_WRITE_KEY|SMC_MSG_GET_KEY_INFO|SMC_DATA|SMC_WSIZE|SMC_SIZE|SMC_ID|SMC_MSG)\s+.+$',transport,re.M)
    fourcc = re.search(r'^#define _SMC_KEY\(s\) .+$',header,re.M).group(0)
    expression = re.search(r'msg = \(FIELD_PREP\(SMC_MSG, cmd\).*?;',transport,re.S).group(0).replace('smc->msg_id','id')
    oracle = work/'oracle.c'
    oracle.write_text('''#include <stdint.h>
#include <stdio.h>
#include <string.h>
#define GENMASK_ULL(h,l) ((UINT64_MAX>>(63-(h))) & (UINT64_MAX<<(l)))
#define FIELD_PREP(m,v) (((uint64_t)(v)<<__builtin_ctzll(m))&(m))
'''+'\n'.join(macros)+'\n'+fourcc+'\n'+'''static uint64_t message(uint64_t cmd,uint64_t arg,uint64_t size,uint64_t wsize,uint64_t id) {uint64_t msg;
'''+expression+'''
return msg;}
int main(void) {for (int action=0;action<3;action++) {for(int id=0;id<16;id++) {
uint32_t value=action==1?_SMC_KEY("rest"):_SMC_KEY("phra"); unsigned char bytes[4];memcpy(bytes,&value,4);
printf("%016llx ",(unsigned long long)message(action?SMC_MSG_WRITE_KEY:SMC_MSG_GET_KEY_INFO,_SMC_KEY("MBSE"),action?4:0,0,id));
if(action) {for(int n=0;n<4;n++) {printf("%02x",bytes[n]);}}else {printf("-");}puts("");}}return 0;}
''')
    run('compile-linux-oracle',['cc','-std=c11','-Wall','-Wextra','-Werror',str(oracle),'-o',str(work/'oracle')])
    c_log=run('linux-codec',[str(work/'oracle')])
    if rust_log.read_bytes()!=c_log.read_bytes() or len(c_log.read_text().splitlines())!=48:
        raise SystemExit('C/Rust fixed command oracle mismatch')
    manifest['linux_oracle']={'source_sha256':sha(oracle),'rows':48,'whole_output_equal':True}
    module=load('restart_module',repo/'dross/rv64/module.py')
    packer=load('restart_pack',repo/'dross/rv64/pack.py')
    inputs=work/'inputs';inputs.mkdir(exist_ok=True)
    artifacts={}
    for name in ['init','powerd','apple-smc','power-restart-cpu','power-restartcheck']:
        raw=work/'cargo/aarch64-unknown-none/release'/name
        compact=inputs/name;compact.write_bytes(module.compact(raw.read_bytes()))
        if elf(raw.read_bytes())!=elf(compact.read_bytes()):raise SystemExit('ELF raw/compact header or load mismatch')
        artifacts[name]={'raw_path':str(raw),'raw_sha256':sha(raw),'compact_path':str(compact),'compact_sha256':sha(compact),'elf':elf(compact.read_bytes())}
    conf=inputs/'init.conf'
    conf.write_text('native-check power-restart-cpu 0 @module/powerd=module/powerd @module/power-restart-cpu=module/self\nreboot\n')
    (evidence/'init.conf').write_bytes(conf.read_bytes())
    bundle=inputs/'desktop.bundle'
    modules=[('init',inputs/'init'),('powerd',inputs/'powerd'),('power-restart-cpu',inputs/'power-restart-cpu'),('init.conf',conf)]
    packer.pack(bundle,modules,include_entropy=False)
    data=bundle.read_bytes()
    expected={name:Path(path).read_bytes() for name,path in modules}
    readback={}
    for n in range(struct.unpack_from('<Q',data,8)[0]):
        start=16+n*80;name=data[start:start+64].split(b'\0',1)[0].decode();off,size=struct.unpack_from('<QQ',data,start+64)
        if name in readback or off%4096 or off+size>len(data):raise SystemExit('bundle shape')
        payload=data[off:off+size];readback[name]={'bytes':size,'sha256':hashlib.sha256(payload).hexdigest()}
        if name!='boot-epoch' and expected.pop(name,None)!=payload:raise SystemExit('bundle payload mismatch')
    if expected or set(readback)!={'init','powerd','power-restart-cpu','init.conf','boot-epoch'}:raise SystemExit('bundle module set')
    manifest.update({'artifacts':artifacts,'bundle':{'path':str(bundle),'sha256':sha(bundle),'modules':readback}})
    save()
    markers=['actual Channel type/rights checks reject forged authority PASS',
             'actual retained Process inventory refuses owner death, seals launches and holds endpoint PASS',
             'public status cannot select private restart or raw SMC PASS',
             'malformed/attached/wrong-epoch/refused/dead owner never reaches SMC; no replay PASS',
             'actual service orders seal then fixed SMC sequence, unchanged deadline, retained after ACK PASS',
             'accepted control peer loss retains terminal work and owner custody PASS',
             'source/IPC qualification PASS; zero physical power or sleep calls']
    for cpus in [1,4]:
        command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
        output=bytearray();started=time.monotonic();log=evidence/f'hvf-{cpus}.log'
        with subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as guest,log.open('wb') as stream:
            select=selectors.DefaultSelector();select.register(guest.stdout,selectors.EVENT_READ)
            try:
                while time.monotonic()-started<30:
                    if select.select(.1):
                        chunk=os.read(guest.stdout.fileno(),65536)
                        if chunk:output.extend(chunk);stream.write(chunk);stream.flush()
                        elif guest.poll() is not None:break
                    if guest.poll() is not None or b'panicked at' in output or b'panic on cpu' in output:break
            finally:
                if guest.poll() is None:guest.terminate()
                try:status=guest.wait(timeout=3)
                except subprocess.TimeoutExpired:guest.kill();status=guest.wait()
                select.close()
        text=output.decode(errors='replace')
        checks={marker:marker in text for marker in markers}
        checks.update({'exit0':status==0,'fixture_cleanup':'aarch64: shutdown (success)' in text,'no_panic':'panicked at' not in text and 'panic on cpu' not in text})
        manifest[f'hvf_{cpus}']={'command':command,'checks':checks,'seconds':time.monotonic()-started,'log_sha256':sha(log)};save()
        print('hvf',cpus,all(checks.values()),flush=True)
        if not all(checks.values()):print(text[-15000:]);raise SystemExit(1)
    manifest['sources_after']={path:sha(repo/path) for path in sources}
    manifest['changed_sources']=[path for path in sources if manifest['sources_after'][path]!=sources[path]]
    manifest['passed']=not manifest['changed_sources']
    save()
    (evidence/'result.json').write_text(json.dumps({'passed':manifest['passed'],'manifest_sha256':sha(evidence/'manifest.json'),'physical_power_calls':0,'actual_sleep':False},indent=2)+'\n')
    return 0 if manifest['passed'] else 1


if __name__=='__main__':
    sys.dont_write_bytecode=True
    raise SystemExit(main())
