"""Offline admission for the exact wired and USB-observed NoHigh pairs; no device imports."""
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
from native_elf import inspect
import boot_profiles

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
MARKER = b'DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1'
NORMAL = b'DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1'
RESTART = b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED'
PURPOSE = 'apple-j413-urgent-low-pair-v2'
# Keep the read-only recovery graph (831c2a3b8) separate from the shared
# native-low-cohort.conf, with the current runner's watchdog notification route.
CONFIG = 'dross/aarch64/apple/urgent-low-cohort.conf'
CONFIG_SHA = 'be2e52697bb1a860343eb44391ac6b84244e71cdba89811b957ef01359ddb3e6'
USB_OBSERVER_PURPOSE = 'apple-j413-urgent-low-usb-observer-v1'
USB_OBSERVER_CONFIG = 'dross/aarch64/apple/urgent-low-usb-observer.conf'
USB_OBSERVER_CONFIG_SHA = '1cc10c9fc18a39e072daf347a80c67c8c994e4b4572ceb1ced4fe512ec5ece74'
ROOTFS_SHA = '90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318'
FIRMWARE_SHA = 'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'
ACTORS = {'init','unixd','fsd','serviced','unix-netd','apple-watchdog','apple-usbd','powerd',
          'apple-mtp','apple-pmgr','apple-pinctrl','apple-smc',
          'apple-audio-cutoff-low-check','apple-sio-admac-deny-probe'}
MODULES = ACTORS | {'rootfs.tar','tpmtfw-j413.bin','init.conf','boot-epoch',boot_profiles.MEMBER}
FEATURES = {'urgent-window':['apple-urgent-low-qualification'], 'normal-control':[]}
SOURCE_PATHS = tuple('dross/aarch64/apple/'+n for n in ['probe.py','run.py','capture-network.py','urgent_low_qualification.py','native_elf.py','power_checklist.py']) + (
    'dross/aarch64/apple/boot_profiles.py', 'dross/boot-bundle/src/boot_profiles.rs',
    'dross/kernel/src/platform/fdt/boot.rs', 'dross/kernel/src/platform/aarch64/devices.rs',
    'dross/kernel/src/platform/aarch64/sio_admac_deny/bootstrap.rs',
    'dross/user/powerd/src/main.rs',
    CONFIG, 'dross/user/apple-audio/tools/cutoff-low-check/native/src/main.rs',
    'dross/kernel/src/platform/aarch64/audio_cutoff/urgent.rs',
    'dross/kernel/src/platform/aarch64/audio_cutoff/mod.rs',
    'dross/kernel/src/platform/aarch64/audio_cutoff/low.rs',
    'dross/kernel/src/platform/aarch64/irq.rs','dross/kernel/src/platform/aarch64/aic.rs',
    'dross/kernel/src/arch/aarch64/interrupts.rs','dross/kernel/src/arch/aarch64/trap.S',
    'dross/kernel/src/memory.rs','dross/kernel/Cargo.toml',
    'dross/kernel/tools/urgent-low-check/classify.py',
    'dross/kernel/tools/cutoff-latency-check/codegen_audit_integrated.py')

def digest(data): return hashlib.sha256(data).hexdigest()
def sha(path): return digest(Path(path).read_bytes())
def profiles(config):
    return boot_profiles.qualification(config.decode(), (boot_profiles.Profile.SID2_DENY,))

def graph(purpose):
    if purpose == PURPOSE:
        return CONFIG, CONFIG_SHA
    if purpose == USB_OBSERVER_PURPOSE:
        return USB_OBSERVER_CONFIG, USB_OBSERVER_CONFIG_SHA
    raise ValueError('Unknown urgent LOW qualification purpose')

def source_hashes(commit, purpose=PURPOSE):
    if not re.fullmatch('[0-9a-f]{40}',commit): raise ValueError('Invalid pinned source commit')
    result={}
    config, _ = graph(purpose)
    paths = SOURCE_PATHS if config == CONFIG else (*SOURCE_PATHS, config)
    for name in paths:
        p=subprocess.run(['git','show',commit+':'+name],cwd=REPO,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        if p.returncode: raise ValueError('Pinned source is unavailable: '+name)
        result[name]=digest(p.stdout)
    return result

def modules(data, purpose=PURPOSE):
    config, config_sha = graph(purpose)
    if len(data)<4096 or data[:8]!=b'DROSSRV1' or struct.unpack_from('<Q',data,8)[0]!=len(MODULES):
        raise ValueError('Urgent LOW requires the exact wired low-only module set')
    result={};end=4096
    for i in range(len(MODULES)):
        at=16+i*80;raw=data[at:at+64];name,separator,padding=raw.partition(b'\0')
        if not separator or any(padding): raise ValueError('Noncanonical module name')
        name=name.decode('ascii');off,size=struct.unpack_from('<QQ',data,at+64)
        if name in result or name not in MODULES or off!=end or not size or off+size>len(data):
            raise ValueError('Invalid exact cohort module layout')
        result[name]=data[off:off+size];end=(off+size+4095)//4096*4096
        if any(data[off+size:end]): raise ValueError('Nonzero module padding')
    if set(result)!=MODULES or end!=len(data): raise ValueError('Extra or missing cohort payload')
    if digest(result['init.conf'])!=config_sha or result['init.conf']!=(REPO/config).read_bytes():
        raise ValueError('Configuration/grants differ from reviewed low-only recovery graph')
    if result[boot_profiles.MEMBER]!=profiles(result['init.conf']):
        raise ValueError('Urgent LOW requires the exact SID2 deny profile')
    if digest(result['rootfs.tar'])!=ROOTFS_SHA or digest(result['tpmtfw-j413.bin'])!=FIRMWARE_SHA:
        raise ValueError('Recovery asset identity differs')
    if not re.fullmatch(rb'[0-9]{1,16}',result['boot-epoch']): raise ValueError('Invalid packaging epoch')
    for name in ACTORS: inspect(result[name])
    return result

def flatten(elf):
    inspect(elf)
    phoff=struct.unpack_from('<Q',elf,32)[0];width,count=struct.unpack_from('<HH',elf,54)
    segments=[]
    for i in range(count):
        kind,flags,off,va,pa,size,memory,align=struct.unpack_from('<IIQQQQQQ',elf,phoff+i*width)
        if kind==1 and size:
            relative=va-0xffffffff80200000
            if relative<0 or relative+size>64*1024*1024: raise ValueError('Invalid kernel Image span')
            segments.append((relative,elf[off:off+size]))
    image=bytearray(max(off+len(b)for off,b in segments))
    for off,b in segments:image[off:off+len(b)]=b
    return bytes(image)

def admit(image,bundle,receipt=None,elf=None,runtime=0):
    """Run before any device enumeration/import, queue, port or watchdog action."""
    data=Path(image).read_bytes();marked=MARKER in data
    if receipt is None:
        if marked or elf is not None: raise ValueError('Urgent LOW Image/ELF requires its explicit qualification manifest')
        return None
    if runtime!=0 or bundle is None or elf is None: raise ValueError('Urgent LOW requires runtime0, exact bundle and ELF')
    value=json.loads(Path(receipt).read_text());cohort=value.get('cohort')
    purpose=value.get('purpose')
    _, config_sha=graph(purpose)
    if (cohort not in FEATURES or value.get('features')!=FEATURES[cohort]
        or value.get('cpu_fixture')is not False or value.get('runtime_seconds')!=0
        or value.get('external_watchdog_seconds')!=60 or value.get('native_high')is not False
        or value.get('source_projection_verified')is not True): raise ValueError('Invalid private LOW cohort contract/features')
    if marked!=(cohort=='urgent-window') or NORMAL not in data or RESTART in data:
        raise ValueError('Image is not the selected exact normal/control or private LOW feature')
    boot_profiles.require_kernel(data)
    if len(data)<64 or data[56:60]!=b'ARM\x64' or struct.unpack_from('<Q',data,24)[0]>>1&3!=1:
        raise ValueError('Expected 4KiB AArch64 Image')
    raw=Path(elf).read_bytes()
    if digest(raw)!=value.get('elf_sha256') or digest(data)!=value.get('image_sha256') or flatten(raw)!=data:
        raise ValueError('ELF/Image identity or independent PT_LOAD flattening differs')
    if marked!=(MARKER in raw) or RESTART in raw: raise ValueError('ELF feature marker differs')
    pinned=source_hashes(value.get('source_commit',''),purpose)
    if pinned!=value.get('source_hashes') or any(sha(REPO/name)!=h for name,h in pinned.items()):
        raise ValueError('Pinned loader/caller/kernel source differs')
    fingerprint=value.get('kernel_fingerprint',{})
    if json.loads(fingerprint.get('features','null'))!=FEATURES[cohort]: raise ValueError('Kernel fingerprint has extra/missing features')
    parts=modules(Path(bundle).read_bytes(),purpose)
    if sha(bundle)!=value.get('bundle_sha256') or {n:digest(b)for n,b in parts.items()}!=value.get('modules'):
        raise ValueError('Exact cohort module identities differ')
    if value.get('configuration_sha256')!=config_sha or value.get('embedded_init_sha256')!=digest(parts['init']) or data.count(parts['init'])!=1:
        raise ValueError('Production init/configuration identity differs')
    return value
