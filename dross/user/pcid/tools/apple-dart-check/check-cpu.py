#!/usr/bin/env python3
"""Actual4-core RAM/PMGR IPC/private AWDO exporter gate; no hardware capabilities."""
import argparse,hashlib,json,os,re,subprocess,sys,time
from pathlib import Path
SOURCE=Path(__file__).resolve().parents[5]
REPO=Path(subprocess.check_output(['git','-C',str(SOURCE),'rev-parse','--show-toplevel'],text=True).strip())
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def record(p):return {'path':str(p),'bytes':p.stat().st_size,'sha256':sha(p)}
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for n in ['kernel-handoff','unixd','work','out']:p.add_argument('--'+n,type=Path,required=True)
 a=p.parse_args();work,out=a.work.resolve(),a.out.resolve();assert not work.exists()and work.is_relative_to(REPO/'target');assert not out.exists()and'results'in out.parts and'target'not in out.parts;work.mkdir(parents=True);out.mkdir(parents=True)
 kernel=json.loads(a.kernel_handoff.read_text());assert kernel['passed'];inputs={}
 for name in ['kernel.Image','init']:
  item=kernel['artifacts'][name];path=Path(item['path']).resolve();assert path.is_relative_to(REPO/'target')and sha(path)==item['sha256']and path.stat().st_size==item['bytes'];inputs[name]=path
 unixd=a.unixd.resolve();assert unixd.is_relative_to(REPO/'target')or unixd.is_relative_to(REPO/'dross/target');inputs['unixd']=unixd
 here=Path(__file__).resolve().parent;commands=[]
 def run(command,label,env=None):
  log=out/(label+'.log');started=time.monotonic()
  with log.open('w')as f:r=subprocess.run(command,env=env,stdout=f,stderr=subprocess.STDOUT,timeout=45 if command[0]=='qemu-system-aarch64' else 120)
  commands.append({'command':command,'status':r.returncode,'elapsed_seconds':time.monotonic()-started,'log':record(log)});assert r.returncode==0,log.read_text()[-6000:]
 env=dict(os.environ,RUSTFLAGS='-C link-arg=-zmax-page-size=4096 -C link-arg=-T'+str(SOURCE/'dross/user/user.ld'))
 run(['cargo','build','--offline','--locked','--release','--manifest-path',str(here/'native/Cargo.toml'),'--target','aarch64-unknown-none','--target-dir',str(work/'cargo')],'build-native',env)
 sysroot=Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip());linker=sysroot/'lib/rustlib/aarch64-apple-darwin/bin/rust-lld'
 export_env=dict(os.environ,CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=str(linker),RUSTFLAGS='-C link-self-contained=yes -C target-feature=+crt-static -C relocation-model=static -C link-arg=-no-pie -C link-arg=-zmax-page-size=4096')
 run(['cargo','build','--offline','--locked','--release','--manifest-path',str(here/'Cargo.toml'),'--features','export','--bin','apple-dart-export','--target','aarch64-unknown-linux-musl','--target-dir',str(work/'export-cargo')],'build-export',export_env)
 sys.dont_write_bytecode=True;sys.path.insert(0,str(REPO/'dross/rv64'));from module import compact;from pack import pack
 raw=work/'cargo/aarch64-unknown-none/release/apple-dart-cpucheck';export_raw=work/'export-cargo/aarch64-unknown-linux-musl/release/apple-dart-export';image=work/'apple-dart-cpucheck';image.write_bytes(compact(raw.read_bytes()));exporter=work/'apple-dart-export';exporter.write_bytes(compact(export_raw.read_bytes()))
 conf=work/'init.conf';conf.write_text('channel snapshot\nstart apple-dart-export @snapshot=snapshot\nnative-check apple-dart-cpucheck 0 @snapshot=snapshot\nreboot\n');bundle=work/'modules.bundle';pack(bundle,[('init',inputs['init']),('unixd',unixd),('apple-dart-export',exporter),('apple-dart-cpucheck',image),('init.conf',conf)],include_entropy=False)
 qemu=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','512M','-kernel',str(inputs['kernel.Image']),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none'];run(qemu,'serial')
 text=(out/'serial.log').read_text();checks={
 'maximum_exact_native_loads':'max614 actual fenced RAM words,1229 real PMGR ReadState IPC, unchanged stores'in text,
 'saved_readback_ack':'DART CPU: actual hosted RAM file save/readback AWDO ACK PASS'in text,
 'actual_ram_file':'private /tmp/dross-wifi-dart/wifi-dart.snapshot saved and read back, bytes=10828'in text,
 'data_decoder':'DATA COMPLETE words=614 guards=1229 sids=256 version=0x200; RO observation only'in text,
 'fixture_exit':'apple-dart-cpucheck exited with Ok(0)'in text,
 'shutdown':'aarch64: shutdown (success)'in text,
 'no_panic':not any(v in text for v in ['panicked at','panic on cpu','shutdown (failure)'])}
 m=re.search(r'cold_ns=(\d+) dart_ns=(\d+) total_ns=(\d+) original_budget_ns=(\d+)',text);assert m
 timing=dict(zip(['cold_ns','dart_ns','total_ns','original_budget_ns'],map(int,m.groups())));checks['original_deadline']=timing['original_budget_ns']==2_000_000_000 and timing['total_ns']<timing['original_budget_ns'];passed=all(checks.values())
 result={'passed':passed,'scope':'Actual4-core QEMU/HVF. Same production Engine/private synthetic cold->BAR->chip receipt, exact native RO group/load helpers over aligned owned RAM, production PMGR Client/Session/Engine with1229 real ReadState IPC and0 provider writes, private AWDO codec and static hosted exporter actual RAM fstatfs/mkdir0700/exclusive file0600/save/readback/AWDOSAVE ACK. FDT/grant construction is separately qualified with host object stubs. This RAM fixture has no physical MMIO/IRQ/DMA grant, hardware provenance, native drain or stop qualification.','kernel_handoff':record(a.kernel_handoff),'kernel_source_basis':'Immutable passed build handoff/artifact identity, not a claim that current main still equals its historical kernel source cohort.','inputs':{n:record(path)for n,path in inputs.items()},'commands':commands,'native_RUSTFLAGS':env['RUSTFLAGS'],'export_RUSTFLAGS':export_env['RUSTFLAGS'],'checks':checks,'timing':timing,'artifacts':{'native_raw':record(raw),'native_compact':record(image),'export_raw':record(export_raw),'export_compact':record(exporter)},'script_sha256':sha(Path(__file__))};(out/'result.json').write_text(json.dumps(result,indent=2)+'\n');assert passed,text[-6000:];print('PASS4-core native RAM/PMGR IPC/AWDO export:',timing)
if __name__=='__main__':main()
