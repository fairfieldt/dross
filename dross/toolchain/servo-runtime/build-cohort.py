#!/usr/bin/env python3
"""Assemble one source-matched offscreen Servo packet. No hardware or remote action."""
import argparse,hashlib,json,os,shutil,subprocess,sys
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
sys.path[:0]=[str(REPO/'dross/rv64'),str(REPO/'dross/aarch64/apple')]
from module import compact
from pack import encode,unpack
from native_elf import inspect
ROOT_PIN='3eff2d45c06c2d1ea1bbd5a91ab4faaef534fd9b'
ROUTING_SHA='8cee3397f801ac7999fe3692174e53ec7bcaec486787a9c3e9d50ba86f5cf83e'
UUID='5427c868-97ce-40d8-8ada-0cab94b35735'
NATIVE=('unixd','fsd','serviced','apple-usbd','apple-smc','apple-mtp','apple-watchdog','apple-agxd')
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def digest(b):return hashlib.sha256(b).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in ['work','evidence','routing-manifest','base-cache','actor-root','normal-kernel','production-init','servo','carrier','tls-roots','gate-root']:p.add_argument('--'+name,type=Path,required=True)
 p.add_argument('--branch',required=True);a=p.parse_args()
 assert Path.cwd().resolve()==REPO and subprocess.check_output(['git','branch','--show-current'],text=True).strip()==a.branch
 assert not subprocess.check_output(['git','status','--porcelain'],text=True).strip(),'commit source before assembly'
 work=a.work.resolve();e=a.evidence.resolve();assert work.is_relative_to(REPO/'target') and not work.exists();assert 'results'in e.parts and 'target'not in e.parts and not e.exists()
 def owned(path):
  path=path.resolve(strict=True);assert path.is_relative_to(REPO),path;return path
 for path in [a.base_cache,a.actor_root,a.normal_kernel,a.production_init,a.servo,a.carrier,a.tls_roots]:owned(path)
 head=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip();subprocess.run(['git','merge-base','--is-ancestor',ROOT_PIN,head],check=True)
 gates=a.gate_root.resolve();checks={}
 for name in ['terminal-runtime-vm-1','terminal-page-vm-1','terminal-engine-vm-1','terminal-profile-denied-vm-1','terminal-authority-vm-1']:
  path=gates/name/'result.json';record=json.loads(path.read_text());assert record['passed'] and record['source_unchanged'];checks[name]={'path':str(path),'sha256':sha(path),'passed':True}
 private_inputs=json.loads((gates/'terminal-authority-vm-1/inputs.json').read_text());assert private_inputs['inputs'][str(a.carrier.resolve())]==sha(a.carrier)
 private_sources=json.loads((gates/'terminal-authority-vm-1/source.json').read_text())
 for name,wanted in private_sources['files'].items():
  if name.startswith(('dross/desktop/supervisor/','dross/kernel/','dross/abi/','dross/user/rt/','dross/user/init/')):assert sha(REPO/name)==wanted,name
 restart=gates/'terminal-restart-build-1/build.json';assert json.loads(restart.read_text())['passed'];checks['restart-build']={'path':str(restart),'sha256':sha(restart)}
 low=gates/'terminal-low-codegen-1/audit.json';audit=json.loads(low.read_text());assert audit['stack']['scope_guard_sufficient_for_admitted_graph'];binding=gates/'terminal-low-codegen-1/final-pt-load-comparison.json';assert json.loads(binding.read_text())['normal']['sha256']==sha(a.normal_kernel)
 kernel_sources=json.loads((gates/'terminal-kernel-build-1/source.json').read_text())
 for name,wanted in kernel_sources['files'].items():
  if name.startswith(('dross/kernel/','dross/abi/','dross/user/rt/','dross/user/init/','dross/.cargo/')) or name in ['dross/Cargo.toml','dross/Cargo.lock']:assert sha(REPO/name)==wanted,name
 app_path=gates/'servo-union-build-1/build.json';app=json.loads(app_path.read_text());assert app['returncode']==0 and app['source_unchanged'] and app['native_elf']['staged_sha256']==sha(a.servo)
 app_scope=['dross/abi','dross/user/rt','dross/desktop/browser/engine','dross/desktop/browser/tools','dross/toolchain/c-runtime','dross/toolchain/host','dross/toolchain/std','dross/toolchain/prepare.py','dross/toolchain/mesa','dross/toolchain/native-agx','dross/toolchain/native-gl','dross/toolchain/native-honeykrisp']
 assert not subprocess.check_output(['git','diff','--name-only',app['head'],head,'--',*app_scope],text=True).strip(),'app compiler inputs changed'
 assert not subprocess.check_output(['git','diff','--name-only','fe798c4a',head,'--','dross/user','dross/abi','dross/Cargo.toml','dross/Cargo.lock','dross/netstack3'],text=True).strip(),'native actor compiler sources changed'
 assert not subprocess.check_output(['git','diff','--name-only','f0f45ecb',head,'--','dross/user/unixd/src/compat'],text=True).strip(),'hosted archive adapter changed'
 routing=a.routing_manifest.resolve();assert sha(routing)==ROUTING_SHA;previous=json.loads(routing.read_text());original=previous['cohorts']['gpu']['configuration'];lines=original.splitlines();old=[line for line in lines if line.startswith('native-check oscar-compositionsession ')];assert len(old)==1
 roots=owned(a.tls_roots);assert 0<roots.stat().st_size<=1<<20
 command=('native-check oscar-servo-cohort 0 @+agx=factory @module/oscar-browser-native=child @servo-control=session-control @module/tls-roots.pem=asset/tls-roots %child-name=oscar-browser-native %arg=--hardware %run-ms=45000'+f' %asset-bytes/tls-roots={roots.stat().st_size} %asset-sha256/tls-roots={sha(roots)}')
 configuration='channel servo-control\n'+'\n'.join(command if line==old[0] else line for line in lines)+'\n'
 assert 'native powerd 'not in configuration and '=terminal-control'not in configuration and '=smc-restart'not in configuration
 assert '%boot-epoch=' not in configuration and '%writable=1'not in configuration and UUID in configuration
 assert configuration.count('native apple-agxd ')==1 and ' @hardware/apple-agx=hardware @agx=factory %mode=serve'in configuration
 assert all(line in configuration for line in lines if line!=old[0]);assert '@display='not in command and '@seat='not in command
 work.mkdir(mode=0o700);e.mkdir();base=json.loads((a.base_cache/'manifest.json').read_text());modules={};raw={};elf={};depfiles={}
 for name in NATIVE:raw[name]=a.actor_root/'aarch64-unknown-none/release'/name
 raw['unix-netd']=a.actor_root/'network/aarch64-unknown-none/release/unix-netd'
 raw.update({'init':a.production_init,'oscar-browser-native':a.servo,'oscar-servo-cohort':a.carrier})
 for name,path in raw.items():
  path=owned(path);data=path.read_bytes();before=inspect(data);payload=compact(data);after=inspect(payload)
  normalized=bytearray(data);normalized[40:48]=bytes(8);normalized[58:64]=bytes(6)
  assert inspect(normalized)['loads']==after['loads'],name
  modules[name]=payload;elf[name]={'source':str(path),'original':before,'packed':after,'load_bytes_unchanged_except_section_header_metadata':True,'normalized_header_spans':[[40,48],[58,64]]}
  dep=path.with_suffix('.d')
  if dep.is_file():shutil.copy2(dep,e/(name+'.d'));depfiles[name]={'source':str(dep),'sha256':sha(dep)}
 for name in ['rootfs.tar','tpmtfw-j413.bin']:
  path=owned(a.base_cache/name);assert sha(path)==base['modules'][name]['destination_sha256'];modules[name]=path.read_bytes()
 modules['tls-roots.pem']=roots.read_bytes();modules['init.conf']=configuration.encode()
 assert len(modules)<=48 and 'entropy.seed'not in modules and 'boot-epoch'not in modules
 packet=work/'servo-m2.bundle';packet.write_bytes(encode(modules.items()));packet.chmod(0o600);readback=unpack(packet.read_bytes());assert readback==modules
 image=work/'kernel.Image'
 # Select Image by the audited kernel artifact receipt, never by an old packet.
 normal_artifacts=json.loads((gates/'terminal-kernel-build-1/artifacts.json').read_text());source_image=owned(Path(normal_artifacts['normal-image']['path']));shutil.copy2(source_image,image);assert sha(image)==normal_artifacts['normal-image']['sha256']
 assert image.read_bytes().count(modules['init'])==1
 normal_elf=work/'kernel.elf';shutil.copy2(a.normal_kernel,normal_elf)
 names=subprocess.check_output(['git','ls-files','-z'],text=False).split(b'\0');sources={os.fsdecode(n):sha(REPO/os.fsdecode(n)) for n in names if n and (REPO/os.fsdecode(n)).is_file()}
 (e/'source.json').write_text(json.dumps({'head':head,'files':sources},indent=2)+'\n')
 plan_paths=list((REPO/'dross/desktop/browser/target/m2-build').glob('aarch64-unknown-dross/release/build/dross-native-honeykrisp-*/out/honeykrisp-link-plan.json'));assert len(plan_paths)==1
 plan=e/'honeykrisp-link-plan.json';shutil.copy2(plan_paths[0],plan)
 record={'source':head,'root_union':ROOT_PIN,'source_pin':{'path':str(e/'source.json'),'sha256':sha(e/'source.json')},'state':'source/CPU qualified; HELD for Root source review and complete packet/hardware admission','hardware_actions':0,'remote_actions':0,'normal_kernel_features':[],
  'kernel':{'path':str(image),'sha256':sha(image),'elf_path':str(normal_elf),'elf_sha256':sha(normal_elf),'embedded_production_init_sha256':digest(modules['init']),'embedded_init_occurrences':1},
  'bundle':{'path':str(packet),'sha256':sha(packet),'bytes':packet.stat().st_size,'full_readback':True,'modules':{n:{'sha256':digest(v),'bytes':len(v)}for n,v in modules.items()}},'configuration':configuration,'routing_baseline':{'path':str(routing),'sha256':ROUTING_SHA,'only_changes':['add private servo-control channel','replace composition check with supervised offscreen Servo']},
  'native_elf':elf,'native_depfiles':depfiles,'input_receipts':{name:{'path':str(gates/name),'sha256':sha(gates/name)}for name in ['terminal-kernel-build-1/source.json','terminal-kernel-build-1/commands.json','terminal-actors-build-1/commands.json','terminal-actors-build-1/network-command-2.json','network-upstream-copy.json','cohort-network-dependencies-1/directory-source.json','union-dependencies-1/directory-source.json','hardware-base-copy.json','tls-root-copy.json','renderer-retention-control.json']},'cpu_gates':checks,'guarded_low_audit':{'path':str(low),'sha256':sha(low),'binding_sha256':sha(binding),'stack':audit['stack']},
  'sdk_provider':{'app_build':str(app_path),'app_build_sha256':sha(app_path),'exact_configuration':app['configuration'],'default_features':app['actual_servo_features'],'provider_link_plan':str(plan),'provider_link_plan_sha256':sha(plan),'mesa_copy_manifest':str(gates/'runtime-mesa-copy.json'),'mesa_copy_manifest_sha256':sha(gates/'runtime-mesa-copy.json')},
  'grants':{'private_carrier':['child image Memory','session-control Channel','factory Channel (closed before launch)','TLS input Memory (bounded immutable snapshot)'],'servo_child':['one attenuated renderer Channel','readonly TLS Memory','private native-fault Channel','private app-control Channel'],'never_to_child':['factory','device','display','input','files','network','system','raw hardware']},
  'terminal_inventory_scope':'Source includes reviewed3eff terminal-actor baseline; this graphics graph has no powerd terminal-control/smc-restart request and activates neither private terminal inventory mode.',
  'entropy_epoch':'No frozen entropy/epoch module; loader supplies fresh seed/epoch, init injects boot-epoch once. No explicit duplicate metadata.',
  'expected_native_markers':['servo-cohort: local HTML/DOM/JavaScript/layout/native-GL pixels passed --hardware','servo-cohort: clean engine/context/fault shutdown PASS --hardware','servo-supervisor: child exit=0 faults=0 failure=None'],
  'limitations':['CPU page used explicit software rendering; no M2 page acceptance yet','Persistent storage and durable/concurrent WAL unproved','No window/composition/display presentation claim','No physical latency/Low/fault-tolerance or added hardware admission'],
  'retained_consumer':'Root must manually hash-check copy before scripts; Source review and packet admission precede Root-only M2 GPU test. Task owns cleanup after Root last-consumer acknowledgment.'}
 (work/'manifest.json').write_text(json.dumps(record,indent=2)+'\n');(work/'manifest.json').chmod(0o600);(e/'manifest.json').write_text(json.dumps(record,indent=2)+'\n');print('prepared one held source-matched Servo hardware packet:',work)
if __name__=='__main__':main()
