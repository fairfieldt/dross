#!/usr/bin/env python3
"""Compose source-matched normal Wi-Fi observation and muted ADMAC packets.

No hardware/queue/network-device operation. Base data must already have been
manually copied and hash-verified into this checkout's cache. Native ELFs are
fresh current-source inputs; this script never opens another checkout target.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import sys
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import boot_profiles

ROOT = Path(__file__).resolve().parents[3]
LOW = 'native-check apple-audio-cutoff-low-check 0 @hardware/apple-audio-cutoff-low-check=descriptor %cpu=0'
UUID = '5427c868-97ce-40d8-8ada-0cab94b35735'
BASE_DATA = {'rootfs.tar': '90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318',
             'tpmtfw-j413.bin': 'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'}
COMMON = ('init','unixd','fsd','serviced','unix-netd','apple-watchdog','apple-usbd',
          'apple-mtp','apple-pmgr','apple-pinctrl','apple-smc','apple-audio-cutoff-low-check')
PROBES = {'wifi-deny':'apple-pcie-link', 'admac-muted':'apple-admac-muted-probe',
          'admac-guard':'apple-admac-muted-probe',
          'wifi-topology':'apple-pcie-link', 'wifi-passive1':'apple-pcie-link',
          'wifi-deny-progress':'apple-pcie-link', 'wifi-topology-progress':'apple-pcie-link',
          'wifi-passive1-progress':'apple-pcie-link'}
DEFAULT_COHORTS = ('wifi-deny', 'admac-muted')
WIFI = ('native apple-pcie-link %mode=cold-deny @hardware/apple-pcie-link=hardware '
        '@!hardware/apple-pcie-cold-deny=deny @pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio')
WIFI_MODES = {'wifi-deny': WIFI,
              'wifi-deny-progress': WIFI.replace('%mode=cold-deny', '%mode=cold-deny-progress'),
              'wifi-topology': WIFI.replace('%mode=cold-deny', '%mode=cold-topology'),
              'wifi-topology-progress': WIFI.replace('%mode=cold-deny', '%mode=cold-topology-progress'),
              'wifi-passive1': WIFI.replace('%mode=cold-deny', '%mode=cold-passive1'),
              'wifi-passive1-progress': WIFI.replace('%mode=cold-deny', '%mode=cold-passive1-progress')}
MUTED = 'native apple-admac-muted-probe @admac-muted=owner %cpu=0'

SMC_RADIO=' @smcradio=radio %chip=$apple-smc-chip %board=$apple-smc-board %radio-profile=$apple-smc-radio-profile'
MUTED_OWNER=' @!hardware/apple-sio-admac-deny=deny @hardware/apple-audio-transport-ro=transport @admac-muted=muted %cpu=0'
LOW_SOURCE=ROOT/'dross/kernel/tools/cutoff-latency-check/native-low-cohort.conf'


def require(ok, reason):
    if not ok: raise ValueError(reason)


def sha(path):
    with Path(path).open('rb') as f: return hashlib.file_digest(f,'sha256').hexdigest()


def record(path):
    path=Path(path);return {'bytes':path.stat().st_size,'sha256':sha(path)}


def load(path,name):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m


def modules_for(cohorts):
    require(all(mode in PROBES for mode in cohorts), 'unknown cohort')
    require(bool(cohorts) and len(set(cohorts)) == len(cohorts), 'empty or duplicate cohort')
    return (*COMMON, *dict.fromkeys(PROBES[mode] for mode in cohorts))


def _configuration(mode, low):
    require(mode in PROBES,'unknown cohort')
    lines=[line for line in low.splitlines() if line not in ('channel sio-deny-ready','wait sio-deny-ready 4000')
           and not line.startswith('native apple-sio-admac-deny-probe ')]
    at=lines.index(LOW)
    if mode in WIFI_MODES:
        lines=['channel pmgrwifi','channel smcradio',*lines]
        lines=[line+SMC_RADIO
               if line.startswith('native apple-smc ') else line for line in lines]
        lines=[line.replace('@pmgrobserve=observe','@pmgrwifi=wifi @pmgrobserve=observe')
               if line.startswith('native apple-pmgr ') else line for line in lines]
        lines.insert(lines.index(LOW)+1,WIFI_MODES[mode])
    else:
        lines=['channel admac-muted',*lines]
        lines=[line+MUTED_OWNER+(' %sio-guard=v1' if mode=='admac-guard' else '')
               if line.startswith('native apple-pmgr ') else line for line in lines]
        lines.insert(lines.index(LOW)+1,MUTED)
    return '\n'.join(lines)+'\n'


def configuration(mode, low):
    text = _configuration(mode, low)
    validate(mode, text)
    return text


def validate(mode,text):
    require(mode in PROBES,'unknown cohort')
    lines=text.splitlines()
    allowed={'apple-watchdog','apple-usbd','apple-smc','apple-mtp','fsd','unix-netd','apple-pmgr','apple-pinctrl',PROBES[mode]}
    native=[line for line in lines if line.startswith('native ')]
    require({line.split()[1] for line in native}==allowed,'native actor scope')
    for name in allowed:require(sum(line.startswith('native '+name+' ') for line in lines)==1,'sole owner '+name)
    baseline={line.split()[1]:line for line in LOW_SOURCE.read_text().splitlines() if line.startswith('native ')}
    expected=dict(baseline);expected.pop('apple-sio-admac-deny-probe')
    expected[PROBES[mode]]=WIFI_MODES[mode] if mode in WIFI_MODES else MUTED
    if mode in WIFI_MODES:
        expected['apple-smc']+=SMC_RADIO
        expected['apple-pmgr']=expected['apple-pmgr'].replace('@pmgrobserve=observe','@pmgrwifi=wifi @pmgrobserve=observe')
    else:expected['apple-pmgr']+=MUTED_OWNER+(' %sio-guard=v1' if mode=='admac-guard' else '')
    require(set(expected)==allowed and all(line==expected[line.split()[1]] for line in native),'exact native capabilities only')

    require(lines.count(LOW)==1,'mandatory exact Low117')
    require(sum(line.startswith('native-check ') for line in lines)==1,'extra privileged check')
    require(all(not line.startswith(('reboot','native-check apple-pcie','native-check apple-admac')) for line in lines),'retained park')
    for word in ('%writable','apple-pcie-dma','apple-sio-admac-deny-probe','powerd','apple-restart','high','codec','I2C','MCA','NCO','entropy.seed','snapshot','export'):
        require(word not in text,'excluded scope '+word)
    wdt=next(line for line in native if line.startswith('native apple-watchdog '))
    require(wdt.endswith('%seconds=0'),'runtime watchdog must be0')
    fs=next(line for line in native if line.startswith('native fsd '))
    require('%partition=2 ' in fs and '%uuid='+UUID in fs,'RO external root identity')
    net=next(line for line in native if line.startswith('native unix-netd '))
    require(all(token in net.split() for token in ('%ip=192.168.0.206','%prefix=24','%gateway=192.168.0.1','%dns-server=192.168.0.1')),'wired recovery identity')
    require('start /usr/sbin/dropbear -F -s -p 192.168.0.206:22 -r /tmp/m2-hostkey' in lines,'authenticated recovery')
    require('check /usr/bin/kmsg 0 /tmp/boot.log' in lines,'wired kmsg reader')
    for ready in ('smcready','pmgrready','pinctrlready'):
        line='require '+ready+' 5000 7265616479';require(lines.count(line)==1 and lines.index(line)<lines.index(LOW),'readiness '+ready)
    require(text.index('start /usr/sbin/dropbear ')<text.index(LOW),'recovery before Low/probe')
    require(lines[-1]=='sleep 604800000','retained park instead of kernel reset')
    probe=WIFI_MODES[mode] if mode in WIFI_MODES else MUTED
    require(lines.count(probe)==1 and lines.index(LOW)<lines.index(probe),'exact probe after Low')
    pmgr=next(line for line in native if line.startswith('native apple-pmgr '))
    require('@hardware/apple-pmgr=hardware' in pmgr and '@pmgrobserve=observe' in pmgr and '@pmgrready=ready' in pmgr,'shared PMGR readiness/observe')
    if mode in WIFI_MODES:
        require(text.count('@!hardware/apple-pcie-cold-deny=deny')==1,'one private deny factory')
        require('apple-sio-admac-deny' not in text and 'audio-transport-ro' not in text,'separate boot ownership')
        require('@pmgrwifi=wifi' in pmgr,'sole Wi-Fi power owner')
    else:
        require(text.count('@!hardware/apple-sio-admac-deny=deny')==1 and '@!hardware/apple-sio-admac-deny=deny' in pmgr,'deny factory routed only to PMGR')
        require('@hardware/apple-audio-transport-ro=transport' in pmgr and '@admac-muted=muted' in pmgr and '%cpu=0' in pmgr,'private CPU0 muted owner')
        require('apple-pcie' not in text and 'smcradio' not in text,'separate boot; no radio path')
    # All commands, channels, capabilities and their order come from this source
    # recipe. In particular, no extra app, grant or shell command is accepted.
    require(text == _configuration(mode, LOW_SOURCE.read_text()), 'exact source-selected recipe')


def diagnostic_contract(mode):
    contracts = {
        'wifi-deny-progress': ('cold-deny-progress', ['BEGIN','CHECK'], 'ColdDenyRetained', 1),
        'wifi-topology-progress': ('cold-topology-progress', ['BEGIN','CHECK','TOPOLOGY'], 'ColdTopologyQualified', 5),
        'wifi-passive1-progress': ('cold-passive1-progress', ['BEGIN','CHECK','TOPOLOGY','PASSIVE1'], 'ColdPassive1', 7),
    }
    if mode not in contracts: return {}
    name,prefix,phase,opcode = contracts[mode]
    return {'diagnostic_mode':name,'cold_syscall_prefix':prefix,
            'expected_terminal_phase':phase,'user_terminal_stage':15,
            'user_terminal_opcode':opcode,
            'terminal_log_prefix':'apple-pcie-link: '+name+' terminal phase='}


def readback(path, selected):
    data=Path(path).read_bytes();require(data[:8]==b'DROSSRV1','bundle magic')
    count=struct.unpack_from('<Q',data,8)[0];require(count==len(selected)+1,'exact bundle member count')
    seen={};spans=[]
    for i in range(count):
        row=data[16+i*80:96+i*80];name=row[:64].split(b'\0',1)[0].decode();off,size=struct.unpack_from('<QQ',row,64)
        require(name not in seen and off%4096==0 and off>=16+80*count and off+size<=len(data),'member identity/range')
        require(all(off+size<=a or off>=b for a,b in spans),'overlapping bundle');spans.append((off,off+size));payload=data[off:off+size]
        if name=='boot-epoch':require(payload.isdigit() and int(payload)>0,'nonzero boot epoch')
        else:require(name in selected and payload==Path(selected[name]).read_bytes(),'exact member '+name)
        seen[name]={'bytes':size,'sha256':hashlib.sha256(payload).hexdigest()}
    require(set(seen)==set(selected)|{'boot-epoch'},'unselected payload')
    return seen


def main():
    ap=argparse.ArgumentParser(description=__doc__);ap.add_argument('--cache',type=Path,required=True);ap.add_argument('--modules',type=Path,required=True);ap.add_argument('--image',type=Path,required=True);ap.add_argument('--out',type=Path,required=True);ap.add_argument('--evidence',type=Path,required=True);ap.add_argument('--cohort',action='append',choices=tuple(PROBES),help='select one cohort; repeat for multiple (default: wifi-deny and admac-muted)');a=ap.parse_args()
    cohorts=tuple(a.cohort or DEFAULT_COHORTS)
    module_names=modules_for(cohorts)
    head=subprocess.check_output(['git','-C',str(ROOT),'rev-parse','HEAD'],text=True).strip()
    require(not subprocess.check_output(['git','-C',str(ROOT),'status','--porcelain'],text=True),'clean committed source required')
    for path in (a.cache,a.modules,a.image):require(path.resolve().is_relative_to(ROOT/'target'),'inputs must be own task cache')
    require(not a.out.exists(),'fresh artifact directory required');a.out.mkdir(parents=True);a.evidence.mkdir(parents=True,exist_ok=True)
    for name in ('low-reference.conf',*BASE_DATA):
        require((a.cache/name).resolve().is_relative_to(a.cache.resolve()),'base data must be an own-cache copy '+name)
    require((a.cache/'low-reference.conf').read_bytes()==LOW_SOURCE.read_bytes(),'source-matched Low/recovery reference')
    for name,expected in BASE_DATA.items():require(sha(a.cache/name)==expected,'accepted base data '+name)
    elf=load(ROOT/'dross/aarch64/apple/native_elf.py','native_elf');packer=load(ROOT/'dross/rv64/pack.py','driver_pack')
    source_id=bytes.fromhex(head)+b'AMW1'+bytes(8)
    native={}
    for name in module_names:
        path=a.modules/name
        require(path.resolve().is_relative_to(a.modules.resolve()),'native ELF must be an own-cache copy '+name)
        native[name]=elf.inspect(path.read_bytes())
        if name in ('apple-pmgr','apple-admac-muted-probe'):require(source_id in path.read_bytes(),'exact final AMW source '+name)
    image=a.image.read_bytes();require(image[56:60]==b'ARM\x64','normal A64 Image')
    require(b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED' not in image,'qualification Image excluded')
    require(image.count((a.modules/'init').read_bytes())==1,'true production init embedded once')
    shutil=__import__('shutil');shutil.copyfile(a.image,a.out/'kernel.Image')
    manifest={'source':head,'kernel_mode':'normal','kernel_features':[],'runtime_seconds':0,'external_watchdog_seconds':60,'camera':False,'rootfs_read_only':True,'root_uuid':UUID,'partition':2,'wired':{'ip':'192.168.0.206/24','gateway':'192.168.0.1','dns':'192.168.0.1'},'AMW_source_id':source_id.hex(),'native_ELFs':native,'Image':record(a.out/'kernel.Image'),'cohorts':{},'hardware_actions':False,'physical_acceptance':'unqualified; Root alone executes separate boots'}
    for mode in cohorts:
        probe=PROBES[mode]
        conf=configuration(mode,(a.cache/'low-reference.conf').read_text());confpath=a.modules/(mode+'.conf');confpath.write_text(conf)
        selected={name:a.modules/name for name in (*COMMON,probe)};selected.update({name:a.cache/name for name in BASE_DATA});selected['init.conf']=confpath
        if mode in ('admac-muted', 'admac-guard'):
            boot_profiles.require_kernel(image)
            profile = a.out / (mode + '.boot-profiles')
            profile.write_bytes(boot_profiles.qualification(conf, (boot_profiles.Profile.SID2_DENY,)))
            selected[boot_profiles.MEMBER] = profile
        bundle=a.out/(mode+'.bundle');packer.pack(bundle,sorted(selected.items()),include_entropy=False);members=readback(bundle,selected)
        manifest['cohorts'][mode]={'bundle':record(bundle),'members':members,'config':conf,'config_sha256':hashlib.sha256(conf.encode()).hexdigest(),'normal_Image':manifest['Image']['sha256'],'separate_boot':True,'retained_park':True,
            **diagnostic_contract(mode)}
    (a.out/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n');(a.evidence/'packet.json').write_text(json.dumps(manifest,indent=2)+'\n')
    print(json.dumps({'source':head,'out':str(a.out),'cohorts':list(manifest['cohorts']),'hardware_actions':False},indent=2))

if __name__=='__main__':main()
