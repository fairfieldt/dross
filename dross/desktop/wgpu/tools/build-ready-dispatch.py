#!/usr/bin/env python3
"""Link the finite receive-before-poll candidate; replace only owner in checked native79 inputs. No hardware."""
import argparse,hashlib,json,os,shlex,shutil,subprocess,sys
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
sys.path[:0]=[str(ROOT/'dross/rv64'),str(ROOT/'dross/aarch64/apple')]
from pack import encode,unpack
from module import compact
from native_elf import inspect
BASE='e3f62d522d000c85bfd19202200696b90785bcf0'
EXPECTED={'kernel.Image':'0bcb06c6148515274d62d54eb7a5a0ef3d726cf4d722fad2a3a5a3a9f01be1f8','owner-latency.bundle':'5f49c1ce5a9008ee90224ad94a7943207476e532890689e1e911f9725198e4a4','manifest.json':'40df1aeeac9e6ef3d1d14578abf021d07cc8e143d07793580003f6352857b1ed'}
PROTECTED=['dross/user/apple-agxd/src/owner_service.rs','dross/user/apple-agxd/src/owner_latency.rs','dross/user/apple-agxd/src/rpc.rs','dross/user/apple-agxd/src/main.rs','dross/user/apple-agxd/Cargo.toml','dross/kernel','dross/abi','dross/user/rt','dross/user/apple-agx-service','dross/user/apple-agx','dross/user/apple-agxd/src/hardware','dross/user/apple-agxd/src/hardware.rs','dross/user/apple-agxd/src/uat','dross/user/apple-agxd/src/uat.rs','dross/user/apple-agxd/src/execution','dross/user/apple-agxd/src/execution.rs','dross/user/apple-agxd/src/owner.rs','dross/user/apple-agxd/src/bo.rs','dross/user/apple-agxd/src/firmware.rs','dross/user/apple-agxd/src/terminal_owner.rs','dross/user/apple-agxd/src/submission.rs','dross/desktop/wgpu/src','dross/desktop/native','dross/desktop/core','dross/desktop/vendor','dross/toolchain','dross/Cargo.lock','dross/.cargo']
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def digest(b):return hashlib.sha256(b).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for n in ['cache','work','out','evidence']:p.add_argument('--'+n,type=Path,required=True)
 p.add_argument('--branch',required=True);a=p.parse_args()
 def guard():
  assert Path.cwd().resolve()==ROOT and subprocess.check_output(['git','branch','--show-current'],text=True).strip()==a.branch
  assert not subprocess.check_output(['git','status','--porcelain'],text=True).strip(),'clean immutable source required'
 guard();head=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip();subprocess.run(['git','merge-base','--is-ancestor',BASE,head],check=True)
 for v in [a.cache,a.work,a.out]:assert v.resolve().is_relative_to(ROOT/'target')
 assert not a.out.exists();e=a.evidence.resolve();assert 'results'in e.parts and 'target'not in e.parts;e.mkdir(parents=True,exist_ok=False)
 for n,h in EXPECTED.items():assert sha(a.cache/n)==h,n
 protected=subprocess.check_output(['git','diff','--name-only',BASE,head,'--',*PROTECTED],text=True).splitlines();assert not protected,protected
 service_path='dross/user/apple-agxd/src/service.rs';old_service=subprocess.check_output(['git','show',BASE+':'+service_path],text=True)
 new_service=(ROOT/service_path).read_text();query='    pub fn call_capacity_full(&self) -> bool {\n        self.active.len() >= MAX_CALLS\n    }\n';assert new_service.replace(query,'',1)==old_service,'Only internal capacity query may change service'
 original=unpack((a.cache/'owner-latency.bundle').read_bytes());baseline=json.loads((a.cache/'manifest.json').read_text());assert baseline['source']==BASE
 for n,b in original.items():assert digest(b)==baseline['bundle']['modules'][n]['sha256']
 env=dict(os.environ,RUSTFLAGS='-C link-arg=-zmax-page-size=4096',DROSS_SOURCE_SHA=head,PYTHONDONTWRITEBYTECODE='1')
 cmd=['cargo','build','--offline','--locked','--release','--target','aarch64-unknown-none','-p','apple-agxd','--bin','apple-agxd','--features','apple-agxd/private-owner-latency','--target-dir',str(a.work),'--message-format=json-render-diagnostics']
 with (e/'build.log').open('w')as log,(e/'cargo-messages.jsonl').open('w')as messages:r=subprocess.run(cmd,cwd=ROOT/'dross',env=env,stdout=messages,stderr=log)
 (e/'command.json').write_text(json.dumps({'argv':cmd,'cwd':str(ROOT/'dross'),'source':head,'env':{k:env[k]for k in ['RUSTFLAGS','DROSS_SOURCE_SHA','PYTHONDONTWRITEBYTECODE']},'status':r.returncode},indent=2)+'\n');assert r.returncode==0
 binary=a.work/'aarch64-unknown-none/release/apple-agxd';raw=binary.read_bytes();before=inspect(raw);payload=compact(raw);after=inspect(payload);normalized=bytearray(raw);normalized[40:48]=bytes(8);normalized[58:64]=bytes(6);assert inspect(normalized)['loads']==after['loads'] and head.encode()in payload
 a.out.mkdir(parents=True,mode=0o700);image=a.out/'kernel.Image';image.write_bytes((a.cache/'kernel.Image').read_bytes());image.chmod(0o600)
 modules=dict(original);modules['apple-agxd']=payload;packet=a.out/'ready-dispatch.bundle';packet.write_bytes(encode(modules.items()));packet.chmod(0o600);assert unpack(packet.read_bytes())==modules
 assert [n for n in original if modules[n]!=original[n]]==['apple-agxd'];assert image.read_bytes().count(original['init'])==1
 # Preserve real Cargo inputs and depinfo before raw outputs are retired.
 deps={};depdir=e/'depinfo'
 for path in a.work.rglob('*.d'):
  dst=depdir/path.relative_to(a.work);dst.parent.mkdir(parents=True,exist_ok=True);shutil.copy2(path,dst)
  first=path.read_text().replace('\\\n',' ').splitlines()[0]
  if ': 'not in first:continue
  for name in shlex.split(first.split(': ',1)[1]):
   src=Path(name);src=src if src.is_absolute()else ROOT/'dross'/src;src=src.resolve()
   if '/target/'in str(src):assert src.is_relative_to(ROOT/'target'),src
   if src.is_file():deps[str(src)]={'sha256':sha(src),'bytes':src.stat().st_size}
 (e/'dependency-inputs.json').write_text(json.dumps(deps,indent=2)+'\n')
 files=subprocess.check_output(['git','ls-files','-z']).split(b'\0');(e/'source.json').write_text(json.dumps({'source':head,'files':{n.decode():sha(ROOT/n.decode())for n in files if n and (ROOT/n.decode()).is_file()}},indent=2)+'\n')
 messages=[json.loads(l)for l in(e/'cargo-messages.jsonl').read_text().splitlines()];actors=[m for m in messages if m.get('reason')=='compiler-artifact'and m['target']['name']=='apple-agxd'];assert actors and all('private-owner-latency'in m['features']for m in actors)
 record={'source':head,'branch':a.branch,'controlled_native79_base':BASE,'hardware_actions':0,'runtime_switches_added':False,'state':'complete private receive-before-poll candidate; original workload/dependencies/deadlines/custody retained; no native result or adoption',
  'kernel':{'path':str(image),'sha256':sha(image),'native79_byte_identical':True},'bundle':{'path':str(packet),'sha256':sha(packet),'bytes':packet.stat().st_size,'full_readback':True,'modules':{n:{'sha256':digest(b),'bytes':len(b),'native79_identical':n!='apple-agxd'}for n,b in modules.items()}},
  'source_equivalence':{'protected_unchanged':PROTECTED,'changed_paths':subprocess.check_output(['git','diff','--name-only',BASE,head],text=True).splitlines()},'configuration_unchanged':original['init.conf'].decode(),'grants_unchanged':baseline['grants_unchanged'],'rootfs':'opaque byte-identical reuse; never extracted','ABI':'Existing native renderer/wire/Memory/rights/custody; Honeykrisp13.5; no device or factory/display authority change',
  'diagnostic':{'owner_feature':'private-owner-latency','owner_thread_only':True,'realm':2,'request_windows':[[1280,1470],[5480,5880]],'row_capacity':768,'pass_capacity':3072,'dump_budget_bytes':196608,'client':'unchanged614b v2 trace and original1440/120s client','scheduling':'one receive before one poll/reply per existing peer unless64-call cap requires old admission order; unchanged1ms notify_wait; no retry/drain loop or Mesa batching','output':'only after existing successful renderer quiescence/retirement gate; sequence+SHA checked binary chunks','coverage':'Require every selected client request and its predecessor/receive-through-reply passes; any missing/foreign/malformed/dropped/budget-exhausted data is a nonpass'},
  'bindings':{'donor_hashes':EXPECTED,'old_owner_sha256':digest(original['apple-agxd']),'new_owner_original_ELF':before,'new_owner_packed_ELF':after,'source_receipt_sha256':sha(e/'source.json'),'dependency_inputs_sha256':sha(e/'dependency-inputs.json'),'command_sha256':sha(e/'command.json'),'old_provider_receipts':baseline['receipts']},
  'limitations':['Nested host intervals include instrumentation/preemption; not shader time or CPU cycles','Logical dependency first/last observations are poll bounds, not GPU duration','Existing client timestamps support a combined external channel/scheduling bound, not separate inbound/outbound latency','Unchanged workload failure remains failure; no gain/adoption claim'],'retained_consumer':'Root immediate manual checked-copy and native owner-latency diagnostic; task owns cleanup after release'}
 for dst in [a.out/'manifest.json',e/'manifest.json']:dst.write_text(json.dumps(record,indent=2)+'\n')
 guard();print('Complete native79 candidate: only apple-agxd changed; no hardware')
if __name__=='__main__':main()
