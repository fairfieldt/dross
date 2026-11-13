"""Pure admission for one normal, actuator-free observed-held graph."""
import hashlib,json,re,struct
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
CONF=(ROOT/'user/init/src/observed-held.conf').read_text()
PROFILE=b'%qualification-profile=agx-observed-held-v1'
PURPOSE='apple-j413-agx-observed-held-v1'
NORMAL=b'DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1'
FORBIDDEN=(b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED',b'DROSS_APPLE_URGENT_LOW_QUALIFICATION')
ELFS=('init','unixd','serviced','apple-watchdog','apple-usbd','apple-smc','apple-mtp','fsd','unix-netd','powerd','apple-agxd','power-terminalcheck')
DATA={'rootfs.tar':'90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318','tpmtfw-j413.bin':'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'}
MODULES=set(ELFS)|set(DATA)|{'init.conf','boot-epoch'}
KNOWN=('apple-smc','powerd','apple-agxd','power-terminalcheck','apple-watchdog','apple-usbd','apple-mtp','fsd','unix-netd','unixd','serviced','/usr/sbin/dropbear','/usr/sbin/dropbearconvert','/usr/bin/kmsg')
LOADERS=('aarch64/apple/probe.py','aarch64/apple/run.py','aarch64/apple/capture-network.py','aarch64/apple/held_observation.py','user/init/src/observed-held.conf','aarch64/apple/network-progress.py','aarch64/apple/kmsg_transport.py')
def sha(path):
    with Path(path).open('rb')as f:return hashlib.file_digest(f,'sha256').hexdigest()
def unpack(data):
    if len(data)<4096 or data[:8]!=b'DROSSRV1':raise ValueError('Invalid observation bundle')
    count=struct.unpack_from('<Q',data,8)[0]
    if not 0<count<=48:raise ValueError('Invalid observation member count')
    out={};end=4096
    for i in range(count):
        at=16+80*i;name=data[at:at+64].split(b'\0',1)[0].decode('ascii');offset,size=struct.unpack_from('<QQ',data,at+64)
        if name in out or offset!=end or not size or offset+size>len(data):raise ValueError('Invalid observation member layout')
        out[name]=data[offset:offset+size];end=(offset+size+4095)//4096*4096
    if end!=len(data):raise ValueError('Observation bundle tail')
    return out

def modules(data):
    out=unpack(data)
    if set(out)!=MODULES or out['init.conf']!=CONF.encode():raise ValueError('Not the exact held-only observation graph')
    if not re.fullmatch(rb'[0-9]{1,16}',out['boot-epoch']):raise ValueError('Observation boot epoch')
    for name in ELFS:
        b=out[name]
        if len(b)<64 or b[:6]!=b'\x7fELF\x02\x01' or struct.unpack_from('<HH',b,16)!=(2,183):raise ValueError('Observation requires native A64 ELF')
    for name,digest in DATA.items():
        if hashlib.sha256(out[name]).hexdigest()!=digest:raise ValueError('Observation immutable base data mismatch '+name)
    return out

def tagged(bundle):
    if bundle is None:return False
    # Do not impose this cohort's module/layout rules on existing normal or
    # four/five-ELF packets. Read only a bounded header and candidate config.
    with Path(bundle).open('rb')as f:
        header=f.read(16)
        if len(header)!=16 or header[:8]!=b'DROSSRV1':return False
        count=struct.unpack_from('<Q',header,8)[0]
        if count>4096:return False
        rows=f.read(count*80)
        for i in range(count):
            row=rows[i*80:(i+1)*80]
            if len(row)!=80:return False
            if row[:64].split(b'\0',1)[0]!=b'init.conf':continue
            offset,size=struct.unpack_from('<QQ',row,64)
            if size>65536:return False
            f.seek(offset)
            if PROFILE in f.read(size):return True
    return False

def admit(image,bundle,receipt=None,runtime=0):
    # Existing normal packets are unaffected. A reserved observed profile must
    # explicitly opt in before any queue, port, proxy or watchdog operation.
    marked=tagged(bundle)
    if receipt is None:
        if marked:raise ValueError('Observed-held graph requires --agx-held-observation MANIFEST')
        return None
    if not marked or runtime!=0:raise ValueError('Observation requires its exact graph and runtime0')
    data=Path(bundle).read_bytes()
    raw=Path(image).read_bytes()
    if len(raw)<64 or raw[56:60]!=b'ARM\x64' or NORMAL not in raw or any(v in raw for v in FORBIDDEN) or struct.unpack_from('<Q',raw,24)[0]>>1&3!=1:raise ValueError('Observation requires normal4KiB Image, no reset/Low qualification')
    v=json.loads(Path(receipt).read_text())
    expected={'purpose':PURPOSE,'cohort':'agx-observed-held','kernel_features':[],'actuator':'absent','runtime_seconds':0,'external_watchdog_seconds':60,'startup_allowance_seconds':5,'request_deadline_ns':2_000_000_000,'cpu_fixture':False,'source_projection_verified':True,'known_process_inventory':list(KNOWN),'global_process_census':False,'capture_transport':'existing-kmsg-gzip-v1'}
    if any(v.get(k)!=x for k,x in expected.items())or not re.fullmatch('[0-9a-f]{40}',v.get('source_commit','')):raise ValueError('Observation source/held-only contract mismatch')
    if sha(image)!=v['image_sha256']or sha(bundle)!=v['bundle_sha256']:raise ValueError('Observation image/bundle hash mismatch')
    checked=modules(data)
    if {n:hashlib.sha256(b).hexdigest()for n,b in checked.items()}!=v['modules']:raise ValueError('Observation module hash mismatch')
    if v.get('configuration_sha256')!=hashlib.sha256(CONF.encode()).hexdigest():raise ValueError('Observation configuration hash mismatch')
    if {n:sha(ROOT/n)for n in LOADERS}!=v['loader_sources']:raise ValueError('Observation loader source mismatch')
    return v


def receipts(plain,capture):
    """Captured logical custody evidence only; missing/deferred logs fail closed.

    Complete gzip transport proves the selected file's bytes, not lossless kernel
    logging, physical firmware stop, a global census or an authenticated reset cause.
    """
    patterns=[
        rb'(?:init|production-init): observed-held: commit epoch=([0-9]+) records=14 live=12; custody retained before AGX IPC',
        rb'(?:init|production-init): observed-held: validated AGX acknowledgement epoch=([0-9]+) status=CustodySealed; no stop proof',
        rb'power-terminalcheck: terminal client: Ok\(Reply \{ epoch: ([0-9]+), status: ResetHeld \}\); all custody retained',
    ]
    matches=[list(re.finditer(p,plain))for p in patterns]
    counts=[len(v)for v in matches]
    complete=capture.get('passed')is True and capture.get('decoded',{}).get('integrity_passed')is True
    matching=counts==[1,1,1] and all(v[0][1]==b'1'for v in matches)
    ordered=matching and matches[0][0].start()<matches[1][0].start()<matches[2][0].start()
    return {'passed':bool(complete and ordered),'complete_selected_file_transport':complete,
            'receipt_counts':counts,'matching_fixed_epoch':bool(matching),'ordered':bool(ordered),
            'actuator':'absent','scope':'Captured source-backed admission/custody receipts only; no firmware stop, DMA cessation, global census or reset proof.'}
