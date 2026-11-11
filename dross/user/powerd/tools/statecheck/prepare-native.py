#!/usr/bin/env python3
"""Compose a status-only native power probe from verified existing artifacts."""
import argparse,hashlib,json,pathlib,shutil,subprocess,sys

ROOT=pathlib.Path(__file__).resolve().parents[5]
def sha(path):return hashlib.sha256(path.read_bytes()).hexdigest()
def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work',type=pathlib.Path,required=True,help='task-owned generated prefix under this checkout target/')
    parser.add_argument('--out',type=pathlib.Path,required=True,help='NEW persistent results directory for pack.json')
    parser.add_argument('--power-evidence',type=pathlib.Path,required=True,help='qualified power handoff.json and adoption.json directory')
    parser.add_argument('--base-conf',type=pathlib.Path,required=True,help='qualified headless native init.conf reference')
    args=parser.parse_args();work=args.work.resolve();out=args.out.resolve();power_evidence=args.power_evidence.resolve()
    if not work.is_relative_to(ROOT/'target'):parser.error('--work must be under this checkout target/')
    if 'results' not in out.parts or 'target' in out.parts or out.exists():parser.error('--out must be a NEW persistent results directory outside target/')
    base=ROOT/'dross/target/apple-m2-desktop';manifest=json.loads((base/'manifest.json').read_text())
    power=json.loads((power_evidence/'handoff.json').read_text())
    assert all(sha(ROOT/name)==value for name,value in power['owned_sources'].items()),'frozen owner source changed'
    adoption=json.loads((power_evidence/'adoption.json').read_text())
    for item in adoption['modules']:
        path=pathlib.Path(item['path']).resolve()
        if not path.is_relative_to(ROOT/'target'):parser.error('adopted power owners must be in this checkout target/')
        assert sha(path)==item['sha256']
    assert sha(base/'kernel.Image')==manifest['files']['kernel.Image']['sha256']
    names=['init','unixd','fsd','serviced','unix-netd','apple-watchdog','apple-usbd','apple-mtp','tpmtfw-j413.bin','rootfs.tar']
    modules={name:base/'modules'/name for name in names}
    modules['tpmtfw-j413.bin']=ROOT/'target/apple-m2/fw-validated/tpmtfw-j413.bin'
    for name,path in modules.items():assert sha(path)==manifest['modules'][name]['sha256'],name
    owners={pathlib.Path(item['path']).name:pathlib.Path(item['path'])for item in adoption['modules']}
    assert set(owners)=={'apple-smc','powerd'}
    modules.update(owners)
    modules['power-statecheck']=work/'artifacts/power-statecheck'
    reference=args.base_conf.read_text().splitlines()
    keep=[]
    for line in reference:
        if line in ['channel agx','channel launch'] or line.startswith('native apple-agxd ') or line.startswith('native-check '):continue
        if line=='channel smcready':keep.extend([line,'channel smcpower','channel powerstate','channel powerready']);continue
        if line.startswith('native apple-smc '):line+=' @smcpower=power'
        if line.startswith('native fsd '):
            assert '%writable=1' not in line
        if line.startswith('check /bin/busybox '):
            keep.append('native powerd @smcpower=smc @powerstate=status @powerready=ready')
            keep.append('require powerready 5000 7265616479')
            keep.append('native-check power-statecheck 0 @powerstate=status')
        keep.append(line)
    config='\n'.join(keep)+'\n'
    assert config.count('native apple-smc ')==1 and config.count('native powerd ')==1
    assert 'control' not in config and 'agx' not in config and '%writable=1' not in config
    inputs=work/'inputs';inputs.mkdir(parents=True,exist_ok=False)
    conf=inputs/'init.conf';conf.write_text(config);modules['init.conf']=conf
    sys.dont_write_bytecode=True
    sys.path.insert(0,str(ROOT/'dross/rv64'));from pack import pack
    pack(inputs/'desktop.bundle',sorted(modules.items()),include_entropy=False)
    shutil.copyfile(base/'kernel.Image',inputs/'kernel.Image')
    record={'source_head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip(),'base_manifest_sha256':sha(base/'manifest.json'),'power_handoff_sha256':sha(power_evidence/'handoff.json'),'adoption_sha256':sha(power_evidence/'adoption.json'),'base_conf_sha256':sha(args.base_conf),'frozen_power_sources_unchanged':True,'adopted_owner_artifacts':adoption['modules'],'source_modules':{n:{'path':str(p),'sha256':sha(p),'bytes':p.stat().st_size}for n,p in modules.items()},'files':{n:{'sha256':sha(inputs/n),'bytes':(inputs/n).stat().st_size}for n in ['kernel.Image','desktop.bundle','init.conf']},'read_only_power':True,'usb_writable':False,'raw_power_or_smc_client_grants':False,'agx_service_or_accelerated_apps':False,'watchdog_runtime_seconds':0}
    out.mkdir(parents=True,exist_ok=False)
    (out/'pack.json').write_text(json.dumps(record,indent=2)+'\n')
    print(inputs)
if __name__=='__main__':main()
