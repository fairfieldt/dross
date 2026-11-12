"""Exact expanded observed-graph reset pair; never a held or five-ELF waiver."""
import hashlib,json,re,struct
from pathlib import Path
import held_observation as held
ROOT=held.ROOT
PROFILE=b'%qualification-profile=agx-observed-reset-after-seal-v1'
MARKER=b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED'
PURPOSE='apple-j413-agx-observed-reset-qualification-v1'
PREMISE='mbse-phra-platform-restart-retain-old-epoch-v1'
COHORTS={'agx-observed-reset-after-seal':(ROOT/'user/init/src/observed-reset.conf').read_text(),
         'agx-observed-reset-after-seal-no-request-control':(ROOT/'user/init/src/observed-reset-control.conf').read_text()}
LOADERS=held.LOADERS+('aarch64/apple/observed_reset_qualification.py','user/init/src/observed-reset.conf','user/init/src/observed-reset-control.conf')
sha=held.sha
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

def modules(data,cohort):
    if cohort not in COHORTS:raise ValueError('Unknown observed reset cohort')
    out=held.unpack(data)
    if set(out)!=held.MODULES or out['init.conf']!=COHORTS[cohort].encode():raise ValueError('Not the exact observed reset graph')
    if not re.fullmatch(rb'[0-9]{1,16}',out['boot-epoch']):raise ValueError('Observed reset epoch')
    for name in held.ELFS:
        b=out[name]
        if len(b)<64 or b[:6]!=b'\x7fELF\x02\x01' or struct.unpack_from('<HH',b,16)!=(2,183):raise ValueError('Observed reset requires native A64 ELF')
    for name,digest in held.DATA.items():
        if hashlib.sha256(out[name]).hexdigest()!=digest:raise ValueError('Observed reset pinned data mismatch')
    return out

def admit(image,bundle,receipt=None,runtime=0):
    marked=tagged(bundle)
    if receipt is None:
        if marked:raise ValueError('Observed reset graph requires --agx-observed-reset MANIFEST')
        return None
    if not marked or runtime!=0:raise ValueError('Observed reset requires exact graph/runtime0')
    raw=Path(image).read_bytes()
    if len(raw)<64 or raw[56:60]!=b'ARM\x64' or MARKER not in raw or held.NORMAL in raw or b'DROSS_APPLE_URGENT_LOW_QUALIFICATION' in raw or struct.unpack_from('<Q',raw,24)[0]>>1&3!=1:raise ValueError('Observed reset requires inhibited4KiB qualification Image')
    v=json.loads(Path(receipt).read_text())
    expected={'purpose':PURPOSE,'kernel_features':['apple-restart-qualification'],'actuator':'sole-smc-after-matching-seal','architectural_premise':PREMISE,'runtime_seconds':0,'external_watchdog_seconds':60,'startup_allowance_seconds':5,'request_deadline_ns':2_000_000_000,'cpu_fixture':False,'source_projection_verified':True,'known_process_inventory':list(held.KNOWN),'global_process_census':False,'capture_transport':'existing-kmsg-gzip-v1'}
    if any(v.get(k)!=x for k,x in expected.items())or not re.fullmatch('[0-9a-f]{40}',v.get('source_commit','')):raise ValueError('Observed reset contract mismatch')
    if sha(image)!=v['image_sha256']or sha(bundle)!=v['bundle_sha256']:raise ValueError('Observed reset image/bundle mismatch')
    out=modules(Path(bundle).read_bytes(),v.get('cohort'))
    if {n:hashlib.sha256(b).hexdigest()for n,b in out.items()}!=v['modules']or v['configuration_sha256']!=hashlib.sha256(out['init.conf']).hexdigest():raise ValueError('Observed reset module/configuration mismatch')
    if {n:sha(ROOT/n)for n in LOADERS}!=v['loader_sources']:raise ValueError('Observed reset loader source mismatch')
    return v
