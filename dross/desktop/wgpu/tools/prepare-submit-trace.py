#!/usr/bin/env python3
"""Replace only the private compositor in checked native68 inputs. Never hardware/remote control."""
import argparse,hashlib,json,os,struct,subprocess,sys
from pathlib import Path
ROOT=Path(__file__).resolve().parents[4]
sys.path[:0]=[str(ROOT/'dross/rv64'),str(ROOT/'dross/aarch64/apple')]
from pack import unpack,encode
from module import compact
from native_elf import inspect
BASE='194bf0e157b2d01fa5c8bba465e3d9745f1373bd'
IMAGE='0bcb06c6148515274d62d54eb7a5a0ef3d726cf4d722fad2a3a5a3a9f01be1f8'
BUNDLE='08403bcc390a08605eb04d7023153345c6767352791bf71f11ecd457ed716639'
PROTECTED=['dross/kernel','dross/abi','dross/user','dross/Cargo.toml','dross/Cargo.lock','dross/.cargo','dross/desktop/native','dross/desktop/core','dross/desktop/wgpu/src/composition.wgsl','dross/desktop/wgpu/src/composition_load.rs','dross/desktop/wgpu/src/composition_session.rs']
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def digest(b):return hashlib.sha256(b).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in ['cache','link-evidence','baseline-manifest','evidence','out']:p.add_argument('--'+name,type=Path,required=True)
 p.add_argument('--branch',required=True);a=p.parse_args()
 def guard():
  assert Path.cwd().resolve()==ROOT and subprocess.check_output(['git','-C',str(ROOT),'branch','--show-current'],text=True).strip()==a.branch
  assert not subprocess.check_output(['git','-C',str(ROOT),'status','--porcelain'],text=True).strip(),'clean immutable source required'
 guard();head=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip();subprocess.run(['git','merge-base','--is-ancestor',BASE,head],check=True)
 for path in [a.cache,a.out]:assert path.resolve().is_relative_to(ROOT/'target')
 assert not a.out.exists();e=a.evidence.resolve();assert 'results'in e.parts and 'target'not in e.parts;e.mkdir(parents=True,exist_ok=False)
 changed=subprocess.check_output(['git','diff','--name-only',BASE,head,'--',*PROTECTED],text=True).splitlines();assert not changed,changed
 link=json.loads((a.link_evidence/'link-manifest.json').read_text());assert link['source']==head and link['private_submit_trace'] and set(link['artifacts'])=={'oscar-windowd-damage'}
 row=link['artifacts']['oscar-windowd-damage'];binary=Path(row['path']).resolve();assert binary.is_relative_to(ROOT/'target')and sha(binary)==row['sha256']
 assert sha(a.cache/'kernel.Image')==IMAGE and sha(a.cache/'damage.bundle')==BUNDLE
 baseline=json.loads(a.baseline_manifest.read_text());assert baseline['source']==BASE and baseline['cohorts']['damage']['sha256']==BUNDLE and baseline['kernel']['sha256']==IMAGE
 modules=unpack((a.cache/'damage.bundle').read_bytes());assert set(modules)==set(baseline['cohorts']['damage']['modules'])
 for name,data in modules.items():
  assert digest(data)==baseline['cohorts']['damage']['modules'][name]['sha256']
  if name not in ['rootfs.tar','tpmtfw-j413.bin','init.conf']:inspect(data)
 conf=modules['init.conf'];assert conf.decode()==baseline['cohorts']['damage']['configuration'] and b'%boot-epoch='not in conf
 raw=binary.read_bytes();before=inspect(raw);payload=compact(raw);after=inspect(payload);normalized=bytearray(raw);normalized[40:48]=bytes(8);normalized[58:64]=bytes(6);assert inspect(normalized)['loads']==after['loads']
 assert head.encode()in payload
 original=modules['oscar-windowd-damage'];modules['oscar-windowd-damage']=payload
 a.out.mkdir(parents=True,mode=0o700)
 image=a.out/'kernel.Image';image.write_bytes((a.cache/'kernel.Image').read_bytes());image.chmod(0o600)
 packet=a.out/'damage-trace.bundle';packet.write_bytes(encode(modules.items()));packet.chmod(0o600);assert unpack(packet.read_bytes())==modules
 assert image.read_bytes().count(modules['init'])==1
 source={'source':head,'base':BASE,'delta':subprocess.check_output(['git','diff','--name-only',BASE,head],text=True).splitlines(),'protected_sources_identical':PROTECTED}
 record={'source':head,'branch':a.branch,'controlled_base':BASE,'state':'bounded diagnostic only; requires source review then Root-only native measurement','source_equivalence':source,
 'kernel':{'path':str(image),'sha256':sha(image),'native68_bytes_identical':True,'unchanged_low_audit':baseline['low_audit']},
 'bundle':{'path':str(packet),'sha256':sha(packet),'bytes':packet.stat().st_size,'full_readback':True,'modules':{n:{'sha256':digest(b),'bytes':len(b),'native68_identical':n!='oscar-windowd-damage'}for n,b in modules.items()}},
 'configuration_unchanged':conf.decode(),'grants_unchanged':baseline['grants'],'ABI':'Existing renderer/Memory/rights/custody, Honeykrisp13.5; no new public GPU wire or runtime selector',
 'instrumentation':{'feature':'private-submit-trace','trace_version':2,'context_binding':'owner ThreadId plus thread-local context token; guards !Send/!Sync; foreign/stale attempts rejected by parser','selection':'after callback4, skip2 eligible per class, then one exact8x16 cell and one640x480 whole callback','record_capacity':8192,'sample_capacity':2,'overflow':'counted, diagnostic parser rejects','output':'only after windowd returns and renderer drops; never within timed submissions','metadata':'numeric kind/opcode/request-id/span-id/interval only; no payload/address/credential','timer_semantics':'nested host wall intervals; instrumentation overhead retained; no shader timing'},
 'unchanged_workload':'1440 updates, original120s client/ack deadlines; failure remains failure',
 'bindings':{'link_manifest':{'path':str(a.link_evidence/'link-manifest.json'),'sha256':sha(a.link_evidence/'link-manifest.json')},'native68_manifest':{'path':str(a.baseline_manifest),'sha256':sha(a.baseline_manifest)},'native68_image_sha256':IMAGE,'native68_bundle_sha256':BUNDLE,'old_windowd_sha256':digest(original),'new_windowd_original_elf':before,'new_windowd_packed_elf':after},
 'rootfs':'opaque bytes reused unchanged; no archive extraction','hardware_actions':0,'remote_actions':0,'retained_consumer':'Root manual checked-copy and2009 source review before native diagnostic; task owns cleanup after last consumer'}
 for path in [a.out/'manifest.json',e/'manifest.json']:path.write_text(json.dumps(record,indent=2)+'\n')
 guard();print('Prepared exact native68 diagnostic packet; changed only oscar-windowd-damage')
if __name__=='__main__':main()
