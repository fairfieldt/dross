#!/usr/bin/env python3
"""Coupled source/host FDT+grant, native descriptor, fault and legacy gates."""
import argparse,hashlib,json,shutil,subprocess,sys,time
from pathlib import Path
SOURCE=Path(__file__).resolve().parents[5]
REPO=Path(subprocess.check_output(['git','-C',str(SOURCE),'rev-parse','--show-toplevel'],text=True).strip())
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def record(p):return {'path':str(p),'bytes':p.stat().st_size,'sha256':sha(p)}
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for n in ['dtb','dart-source','pcie-source','work','out']:p.add_argument('--'+n,type=Path,required=True)
 a=p.parse_args();work,out=a.work.resolve(),a.out.resolve();assert not work.exists()and work.is_relative_to(REPO/'target');assert not out.exists()and'results'in out.parts and'target'not in out.parts;work.mkdir(parents=True);out.mkdir(parents=True)
 assert sha(a.dtb)=='b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577'
 commands=[]
 def run(command,label):
  log=out/(label+'.log');started=time.monotonic()
  with log.open('w')as f:r=subprocess.run(command,stdout=f,stderr=subprocess.STDOUT,timeout=120)
  commands.append({'command':command,'status':r.returncode,'elapsed_seconds':time.monotonic()-started,'log':record(log)});assert r.returncode==0,log.read_text()[-6000:]
 here=Path(__file__).resolve().parent
 run(['cargo','test','--offline','--locked','--manifest-path',str(SOURCE/'dross/Cargo.toml'),'-p','pcid','--no-default-features','--lib','--target-dir',str(work/'pcid-cargo')],'pcid-tests')
 run(['cargo','test','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--features','export','--target-dir',str(work/'collector-cargo')],'collector-tests')
 fixtures=[]
 for name,kind,prop,values in [('okay','s','status',['okay']),('disabled','s','status',['disabled']),('bad-gp','x','power-domains',['ffffffff']),('bad-base','x','reg',['6','81009000','0','4000']),('invalid-status','bx','status',['ff'])]:
  path=work/(name+'.dtb');shutil.copy2(a.dtb,path);run(['fdtput','-t',kind,str(path),'/soc/iommu@681008000',prop,*values],'fdt-'+name);fixtures.append(path)
 run(['cargo','run','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--bin','apple-dart-layout','--target-dir',str(work/'collector-cargo'),'--',str(a.dtb.resolve()),*map(str,fixtures)],'coupled-fdt-grants')
 run([sys.executable,'-B',str(here/'source-check.py'),'--dart',str(a.dart_source.resolve()),'--pcie',str(a.pcie_source.resolve()),'--work',str(work/'source'),'--out',str(out/'source')],'primary-source-differential')
 run(['cargo','test','--offline','--locked','--manifest-path',str(here.parent/'apple-otp-check/Cargo.toml'),'--features','export','--target-dir',str(work/'legacy-cargo')],'legacy-awot-tests')
 for target in ['aarch64-unknown-none','riscv64gc-unknown-none-elf','x86_64-unknown-none']:
  run(['cargo','check','--offline','--locked','--manifest-path',str(SOURCE/'dross/Cargo.toml'),'-p','pcid','--no-default-features','--lib','--target',target,'--target-dir',str(work/'cross-cargo')],'cross-'+target)
 result={'passed':True,'scope':'Source/CPU only. Actual kernel inspector/descriptor producer runs with host object/channel/delegation stubs; no real kernel grant delivery/MMIO/IRQ/DMA/provenance claim. Production Engine faults and native metadata/permissions, actual primary C-macro geometry/plan differential, legacy AWOT and3 no_std architectures.','commands':commands,'dtb':record(a.dtb),'fixtures':[record(f)for f in fixtures],'script_sha256':sha(Path(__file__))};(out/'result.json').write_text(json.dumps(result,indent=2)+'\n');print('PASS coupled DART host/source/grants/faults and legacy AWOT gates')
if __name__=='__main__':main()
