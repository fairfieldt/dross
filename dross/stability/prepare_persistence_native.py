#!/usr/bin/env python3
"""Freeze two complete native app persistence boots. No device/queue/port operations."""
import argparse, hashlib, importlib.util, json, shutil, subprocess, sys, uuid
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
REF=ROOT/'dross/kernel/tools/cutoff-latency-check/native-low-cohort.conf'
UUID='5427c868-97ce-40d8-8ada-0cab94b35735'
BASE={'rootfs.tar':'90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318','tpmtfw-j413.bin':'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'}
ACTORS=('init','unixd','serviced','fsd','unix-netd','apple-watchdog','apple-usbd','apple-smc','apple-mtp','apple-pmgr','apple-pinctrl','apple-audio-cutoff-low-check','apple-sio-admac-deny-probe','oscar-windowd','oscar-persistencecheck')

def sha(p):
    with Path(p).open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m

def configuration(phase,run):
    assert phase in ('seed','cold') and len(run)==32 and all(c in '0123456789abcdef' for c in run)
    lines=[]
    for line in REF.read_text().splitlines():
        if line=='mount root /disk' or line.startswith(('native fsd ','require fsready ')) or line in ('channel fsadmin','channel fsready'):continue
        if line.startswith('broker '):line=line.replace('@fsadmin=admin/files ','').replace('files:files,source:files,','')
        if line=='sleep 604800000':
            lines+=['check-timeout 240000',f'native-check oscar-persistencecheck 0 @disk=block @module/fsd=fsd @module/oscar-windowd=windowd @module/oscar-persistencecheck=self @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @display=display %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %offset=$display-offset %epoch=$boot-epoch %phase={phase} %run-id={run} %partition=2 %uuid={UUID} %files-root=/home{LINKS}']
        lines.append(line)
    return '\n'.join(lines)+'\n'

# This fixture uses the external recovery disk from REF, so copy its layout
# links to the fsd that the checker starts in place of REF's fsd.
LINKS = ''.join(' ' + word for line in REF.read_text().splitlines()
                if line.startswith('native fsd ') for word in line.split()
                if word.startswith('%link='))

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    for name in ('modules','base','image','binding','out','evidence'):ap.add_argument('--'+name,type=Path,required=True)
    a=ap.parse_args();head=subprocess.check_output(['git','-C',str(ROOT),'rev-parse','HEAD'],text=True).strip()
    assert not subprocess.check_output(['git','-C',str(ROOT),'status','--porcelain'],text=True),'committed source required'
    for p in (a.modules,a.base,a.image):assert p.resolve().is_relative_to(ROOT/'target')
    assert a.out.resolve().is_relative_to(ROOT/'target') and not a.out.exists()
    assert 'results' in a.evidence.parts and 'target' not in a.evidence.parts and not a.evidence.exists()
    assert all(sha(a.base/n)==h for n,h in BASE.items())
    bind=json.loads(a.binding.read_text());assert bind['normal_Image_sha256']==sha(a.image) and bind['all_PT_LOAD_equal'] and bind['kernel_features']==[]
    audit=json.loads(a.binding.with_name('audit.json').read_text());assert audit['normal_elf_sha256']==bind['normal']['sha256']
    elf=load('persistence_elf',ROOT/'dross/aarch64/apple/native_elf.py')
    pack=load('persistence_pack',ROOT/'dross/rv64/pack.py')
    profiles=load('boot_profiles',ROOT/'dross/aarch64/apple/boot_profiles.py')
    readback=load('persistence_readback',ROOT/'dross/aarch64/apple/prepare-native-driver-cohorts.py').readback
    selected={name:a.modules/name for name in ACTORS}
    native={name:{'sha256':sha(p),'ELF':elf.inspect(p.read_bytes())} for name,p in selected.items()}
    image=a.image.read_bytes();assert image[56:60]==b'ARM\x64' and image.count((a.modules/'init').read_bytes())==1
    profiles.require_kernel(image)
    assert b'DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1' in image and b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED' not in image
    source_id=bytes.fromhex(head)+b'AMW1'+bytes(8);assert source_id in (a.modules/'apple-pmgr').read_bytes()
    selected.update({n:a.base/n for n in BASE});selected['NotoSans-Regular.ttf']=ROOT/'dross/desktop/fonts/NotoSans-Regular.ttf'
    run=uuid.uuid4().hex
    tracked=subprocess.check_output(['git','-C',str(ROOT),'ls-files','-z'],text=True).split('\0')
    sources={n:sha(ROOT/n) for n in tracked if n and (ROOT/n).is_file()}
    record={'source':head,'tracked_source_hashes':sources,'reference_sha256':sha(REF),'run_id':run,'fixture_path':'/home/notepad-persistence-'+run,'expected_hex':f'Dross Notepad persistence {run}\nExact UTF-8 readback: café\n'.encode().hex(),'external_uuid':UUID,'partition':2,'application_handles':['window','files (scope narrowed; read-only in denial control)','file/NotoSans-Regular.ttf'],'synthetic_input':True,'physical_HID_acceptance':False,'normal_kernel_binding':bind,'normal_low_audit_sha256':sha(a.binding.with_name('audit.json')),'native_ELFs':native,'hardware_actions':False,'boots':{},'retained_fixture':'Only the new dedicated fixture directory and its note.txt; no existing user/Deck file is written or removed.'}
    a.out.mkdir(parents=True);a.evidence.mkdir(parents=True)
    for phase in ('seed','cold'):
        folder=a.out/phase;folder.mkdir();config=configuration(phase,run);cp=folder/'init.conf';cp.write_text(config)
        selected['init.conf']=cp
        profile=folder/profiles.MEMBER
        profile.write_bytes(profiles.qualification(config, (profiles.Profile.SID2_DENY,)))
        selected[profiles.MEMBER]=profile
        pack.pack(folder/'desktop.bundle',sorted(selected.items()),include_entropy=False)
        members=readback(folder/'desktop.bundle',selected);shutil.copyfile(a.image,folder/'kernel.Image')
        record['boots'][phase]={'configuration':config,'members':members,'files':{n:{'sha256':sha(folder/n),'bytes':(folder/n).stat().st_size} for n in ('kernel.Image','desktop.bundle','init.conf')},'runtime_seconds':0,'external_watchdog_seconds':60,'native_execution':'Root only; unexecuted'}
    (a.out/'manifest.json').write_text(json.dumps(record,indent=2)+'\n');(a.evidence/'packet.json').write_text(json.dumps(record,indent=2)+'\n')
    print(json.dumps({'out':str(a.out),'run_id':run,'source':head,'hardware_actions':False},indent=2))
if __name__=='__main__':main()
