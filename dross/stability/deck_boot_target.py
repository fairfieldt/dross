#!/usr/bin/env python3
"""Select a prepared Deck target while retaining gpuq and the legacy lock through return.

The CLI acquires both exclusions. Dross stays held for a bounded session; use
--return-session with target steamos to request its early verified return.
The prepared image must already be installed at the exact captured Dross entry.
"""
import argparse
import base64
import fcntl
import hashlib
import math
import json
import os
from pathlib import Path
import re
import shlex
import signal
import struct
import uuid
import subprocess
import sys
import time
from boot_return_policy import GUID, key, freeze
import deck_run
from ownership import hold_unsafe, handoff
import controller_identity
import run_prepared

# Remote code has no media access. Its only writes select BootNext, narrowly
# remove a firmware-reinserted owned entry from BootOrder after verified return,
# and create or delete the owned Dross entry itself from its frozen bytes.
#
# The Deck firmware boots a full-path SD entry ahead of SteamOS on a plain reboot
# whatever BootOrder says, so that entry exists only while a Dross session is being
# selected or held (results/deck-bootorder-20261109/).
REMOTE = r'''
import base64,json,os,re,subprocess
from pathlib import Path
GUID='8be4df61-93ca-11d2-aa0d-00e098032b8c'
def key(n):return n+'-'+GUID
def raw():
 return {p.name:base64.b64encode(p.read_bytes()).decode() for p in Path('/sys/firmware/efi/efivars').iterdir() if re.fullmatch(r'(Boot[0-9A-Fa-f]{4}|BootCurrent|BootOrder|BootNext|Timeout)-'+GUID,p.name)}
def call(args):
 r=subprocess.run(args,capture_output=True,text=True,timeout=20,check=True);return r.stdout
def report():return dict(raw_base64=raw(),boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip(),hostname=Path('/etc/hostname').read_text().strip())
'''


def media_target(config):
    """Resolve only the captured SD ESP and its exact file-path device-path nodes."""
    raw=base64.b64decode(config['raw_base64'][key('Boot'+config['dross_entry'])],validate=True)
    at=10
    while raw[at:at+2]!=b'\0\0':at+=2
    at+=2;end=at+int.from_bytes(raw[8:10],'little');parts=[];partition=None
    while at<end:
        kind,subtype,size=struct.unpack_from('<BBH',raw,at);node=raw[at:at+size]
        if kind==4 and subtype==1:
            if size!=42 or node[40:]!=b'\x02\x02':raise ValueError('not a captured GPT hard-drive path')
            partition=str(uuid.UUID(bytes_le=node[24:40]))
        if kind==4 and subtype==4:parts.append(node[4:].decode('utf-16le').rstrip('\0'))
        at+=size
    path=''.join(parts).replace('\\','/').lstrip('/')
    if partition!='bd10c55e-79cb-4482-acd2-1ff9d69b9c21' or not path.startswith('EFI/') or any(p in ('','..','.') for p in path.split('/')):
        raise ValueError('captured loader does not name the supported SD ESP')
    return path


def validate_receipt(receipt, config, ticket, identity, now=None):
    now=time.time() if now is None else now
    required={'format':'dross-installed-image-v1','gpuq_ticket':int(ticket),
              'installed_efi_sha256':config['installed_efi_sha256'],'policy_sha256':config['policy_sha256'],
              'raw_base64':config['raw_base64'],'controller_identity':identity}
    if any(receipt.get(k)!=v for k,v in required.items()):raise ValueError('staging receipt does not match image, lease, baseline or controller')
    if not 0<=now-receipt.get('verified_unix',0)<=1800:raise ValueError('staging receipt is stale')
    return receipt


def native_boot_status(text, config, ticket, identity, receipt=None, now=None):
    """Bind the observed armed loader to this controller and the same live boot."""
    now=time.time() if now is None else now
    if not str(ticket).isdigit() or not isinstance(identity,dict) or not identity:
        raise ValueError('armed boot requires an identified lease controller')
    build,rest=text.split('\nDROSS_BOOT_STAT\n',1)
    stat,rest=rest.split('\nDROSS_BOOT_UPTIME\n',1)
    uptime,log=rest.split('\nDROSS_BOOT_LOG\n',1)
    source=json.loads(build)['source_sha']
    epochs=re.findall(r'^btime ([0-9]+)$',stat,re.M)
    up=float(uptime.split()[0])
    if source!=config['native_source_commit'] or len(epochs)!=1 or int(epochs[0])<=0 or not math.isfinite(up) or up<0:
        raise ValueError('native source or boot identity differs')
    if any(x in log for x in ('panic on cpu','kernel fault','checks FAILED','BadElf')):
        raise ValueError('native failure marker')
    bound=dict(format='dross-armed-boot-v1',gpuq_ticket=int(ticket),controller_identity=identity,
               source_commit=source,boot_epoch=int(epochs[0]),installed_efi_sha256=config['installed_efi_sha256'],
               policy_sha256=config['policy_sha256'],loader_status=config['status_marker'])
    if receipt is not None:
        if any(receipt.get(k)!=v for k,v in bound.items()):
            raise ValueError('armed boot receipt differs from current lease, image or boot')
        elapsed=now-receipt['observed_unix']
        if not 0<=elapsed<=7200 or up<receipt['uptime'] or abs(up-receipt['uptime']-elapsed)>15:
            raise ValueError('armed boot receipt has no continuous uptime')
    elif config['status_marker'] not in log:
        raise ValueError('native loader-armed status missing without startup receipt')
    return dict(**bound,uptime=up,observed_unix=now)


def boot_order(value):
    """BootOrder's entry numbers from its efivarfs bytes (attributes first)."""
    b=base64.b64decode(value,validate=True)
    if len(b)<4 or len(b)%2:raise ValueError('invalid BootOrder')
    return [int.from_bytes(b[i:i+2],'little') for i in range(4,len(b),2)]


def idle_state(snapshot, entry):
    """The frozen snapshot without the owned Dross entry, in its variables and its BootOrder."""
    order_key=key('BootOrder');idle={k:v for k,v in snapshot.items() if k!=key('Boot'+entry)}
    if order_key in snapshot:
        b=base64.b64decode(snapshot[order_key],validate=True);owned=int(entry,16)
        idle[order_key]=base64.b64encode(b[:4]+b''.join(w.to_bytes(2,'little') for w in boot_order(snapshot[order_key]) if w!=owned)).decode()
    return idle


def materialize_plan(actual, snapshot, entry):
    """None if the entry already exists exactly; else the entry's bytes and any BootOrder to write. Anything else refuses."""
    if actual == snapshot: return None
    if actual != idle_state(snapshot, entry):raise ValueError('EFI is neither the frozen snapshot nor its idle form')
    order=None
    if key('BootOrder') in snapshot and snapshot[key('BootOrder')]!=actual.get(key('BootOrder')):
        order=','.join(f'{w:04X}' for w in boot_order(snapshot[key('BootOrder')]))
    return base64.b64decode(snapshot[key('Boot'+entry)],validate=True),order


def repair_plan(actual, expected, entry):
    """Only one exact owned insertion may be removed; all other bytes must agree."""
    order_key=key('BootOrder')
    if actual == expected: return None
    if {k:v for k,v in actual.items() if k!=order_key} != {k:v for k,v in expected.items() if k!=order_key}:
        raise ValueError('unrelated raw EFI variable change')
    a=base64.b64decode(actual[order_key],validate=True);b=base64.b64decode(expected[order_key],validate=True)
    if a[:4] != b[:4] or len(a)%2 or len(b)%2: raise ValueError('invalid BootOrder')
    words=[a[i:i+2] for i in range(4,len(a),2)]
    owned=int(entry,16).to_bytes(2,'little')
    if owned in [b[i:i+2] for i in range(4,len(b),2)] or words.count(owned)!=1 or a[:4]+b''.join(w for w in words if w!=owned)!=b:
        raise ValueError('BootOrder differs beyond sole owned insertion')
    return ','.join(f'{int.from_bytes(b[i:i+2],"little"):04X}' for i in range(4,len(b),2))


def remote_code(config, action, number=None):
    """The Python program one remote action runs on SteamOS as root."""
    code=REMOTE+'\ncfg='+repr(config)+'\n'
    # The same pure, locally tested functions run on the remote snapshot.
    import inspect
    helpers='\n'+''.join(inspect.getsource(f) for f in (boot_order,idle_state,materialize_plan,repair_plan))
    if action=='probe': code+='print(json.dumps(report()))\n'
    elif action=='verify-installed':
        card=(Path(__file__).resolve().parents[1]/'deck/sd-card.py').read_text().rsplit('if __name__',1)[0]
        code+='\n'+card+'\nEFI_RELATIVE='+repr(media_target(config))+'''

assert raw()==cfg['raw_base64'],'EFI baseline changed before media proof'
# Permit only the known card's idle SteamOS automount, as in the SD staging controller.
pci=Path('/sys/bus/pci/devices/0000:02:00.0')
cards=[p for p in Path('/sys/bus/mmc/devices').glob('mmc*:*') if pci.name in p.resolve().parts]
assert len(cards)==1 and (cards[0]/'cid').read_text().strip()==CID and (cards[0]/'csd').read_text().strip()==CSD
blocks=[p for p in Path('/sys/class/block').glob('mmcblk*') if re.fullmatch(r'mmcblk[0-9]+',p.name) and cards[0].resolve() in p.resolve().parents]
assert len(blocks)==1
number=(Path('/sys/class/block')/(blocks[0].name+'p2')/'dev').read_text().strip()
rows=[line.split() for line in Path('/proc/self/mountinfo').read_text().splitlines() if line.split()[2]==number]
if rows:
 assert len(rows)==1 and rows[0][4]=='/run/media/deck/DROSS_DATA','unexpected SD data mount'
 users=subprocess.run(['fuser','-m',rows[0][4]],capture_output=True,text=True,timeout=15)
 assert users.returncode==1 and not users.stdout.strip() and not users.stderr.strip(),'SD data is busy'
 subprocess.run(['umount','/dev/'+blocks[0].name+'p2'],check=True,timeout=20)
block,numbers=identity();device='/dev/'+block.name
fd=os.open(device,os.O_RDONLY|os.O_EXCL|os.O_NOFOLLOW)
try:
 a,b=tables();assert os.pread(fd,len(a),0)==a and os.pread(fd,len(b),(BLOCKS-33)*512)==b,'SD GPT differs'
finally:os.close(fd)
mount=Path('/run/dross-boot-target-'+cfg['token']);mount.mkdir(mode=0o700)
try:
 subprocess.run(['mount','-t','vfat','-o','ro,nosuid,nodev,noexec',device+'p1',str(mount)],check=True,timeout=20)
 try:
  image=mount/EFI_RELATIVE;assert image.is_file() and not image.is_symlink()
  actual=digest(image);assert actual==cfg['installed_efi_sha256'],'installed EFI hash differs'
 finally:subprocess.run(['umount',str(mount)],check=True,timeout=20)
finally:mount.rmdir()
assert raw()==cfg['raw_base64'],'EFI changed during media proof'
print(json.dumps(dict(**report(),installed_efi_sha256=actual,SD_CID=CID,exact_GPT=True,efi_relative_path=EFI_RELATIVE,ESP_read_only=True,unmounted_idle_SD_data=bool(rows))))
'''
    elif action=='select':
        code+=helpers+'''
base=raw();snapshot=cfg['raw_base64']
# Dross needs its entry, materialized just before; SteamOS may be selected from either form.
allowed=[snapshot] if NUMBER==cfg['dross_entry'] else [snapshot,idle_state(snapshot,cfg['dross_entry'])]
assert base in allowed,'EFI preflight changed'
number=NUMBER
call(['efibootmgr','--bootnext',number])
a=raw();e=dict(base);e[key('BootNext')]=base64.b64encode(bytes.fromhex('07000000')+int(number,16).to_bytes(2,'little')).decode()
assert a==e,'BootNext readback or unrelated variables changed'
print(json.dumps(report()))
'''.replace('NUMBER',repr(number))
    elif action=='materialize':
        code+=helpers+'''
before=raw();snapshot=cfg['raw_base64'];name=key('Boot'+cfg['dross_entry'])
plan=materialize_plan(before,snapshot,cfg['dross_entry'])
if plan is not None:
 data,order=plan
 # efivarfs takes attributes and load option in one write, creating the variable.
 fd=os.open('/sys/firmware/efi/efivars/'+name,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o644)
 try:assert os.write(fd,data)==len(data),'short efivarfs write'
 finally:os.close(fd)
 if order is not None:call(['efibootmgr','--bootorder',order])
a=report();assert a['raw_base64']==snapshot,'materialized entry differs from the frozen bytes'
print(json.dumps(dict(**a,materialized=plan is not None)))
'''
    elif action in ('restore','retire'):
        # restore follows a verified return; retire undoes a materialization that was never selected.
        code+=helpers+'''
before=raw();snapshot=cfg['raw_base64'];entry=cfg['dross_entry'];idle=idle_state(snapshot,entry);plan=None
if before!=idle:
 plan=repair_plan(before,snapshot,entry)
 if plan is not None:call(['efibootmgr','--bootorder',plan])
 assert raw()==snapshot,'exact EFI restoration failed'
 call(['efibootmgr','--bootnum',entry,'--delete-bootnum'])
 if raw()!=idle:call(['efibootmgr','--bootorder',','.join(f'{w:04X}' for w in boot_order(idle[key('BootOrder')]))])
a=report();assert a['raw_base64']==idle,'owned Dross entry was not retired exactly'
print(json.dumps(dict(**a,before_raw_base64=before,removed_sole_owned_BootOrder_inclusion=plan is not None,retired_entry=before!=idle)))
'''
    else: raise ValueError('unknown action')
    return code

class Backend:
    def __init__(self, out, config, ticket=None, identity=None, receipt=None, native_receipt=None):
        self.out=out;self.config=config;self.count=0;self.ticket=ticket;self.identity=identity;self.receipt=receipt;self.native_receipt=native_receipt
    def verify_image(self):
        if self.receipt is not None:
            return validate_receipt(self.receipt,self.config,self.ticket,self.identity)
        receipt=self.remote('verify-installed')
        receipt.update(format='dross-installed-image-v1',gpuq_ticket=int(self.ticket),
                       policy_sha256=self.config['policy_sha256'],controller_identity=self.identity,verified_unix=time.time())
        validate_receipt(receipt,self.config,self.ticket,self.identity)
        deck_run.save(self.out/f'{self.count:03d}-installed-receipt.json',receipt)
        return receipt
    def remote(self, action, number=None):
        self.count+=1;code=remote_code(self.config,action,number)
        command=shlex.join(['sudo','-n','python3','-c',code])
        r=subprocess.run(deck_run.STEAMOS+[command],capture_output=True,timeout=180 if action=='verify-installed' else 45)
        prefix=f'{self.count:03d}-{action}'
        (self.out/(prefix+'.stdout')).write_bytes(r.stdout);(self.out/(prefix+'.stderr')).write_bytes(r.stderr)
        r.check_returncode();return json.loads(r.stdout)
    def native(self):
        self.count+=1
        command="cat /etc/dross-build.json; printf '\\nDROSS_BOOT_STAT\\n'; cat /proc/stat; printf '\\nDROSS_BOOT_UPTIME\\n'; cat /proc/uptime; printf '\\nDROSS_BOOT_LOG\\n'; /usr/bin/logdump"
        r=subprocess.run(deck_run.NATIVE+[command],capture_output=True,timeout=12)
        (self.out/f'{self.count:03d}-native.log').write_bytes(r.stdout+r.stderr)
        r.check_returncode()
        self.native_text=r.stdout.decode(errors='replace')
        self.native_receipt=native_boot_status(self.native_text,self.config,self.ticket,self.identity,self.native_receipt)
        deck_run.save(self.out/'armed-boot-receipt.json',self.native_receipt)
        return self.native_receipt
    def reboot(self, system):
        self.count+=1
        cmd=['sudo -n systemctl reboot'] if system=='steamos' else ['busybox reboot -f']
        try:
            r=subprocess.run((deck_run.STEAMOS if system=='steamos' else deck_run.NATIVE)+cmd,capture_output=True,timeout=12)
            (self.out/f'{self.count:03d}-reboot-{system}.log').write_bytes(r.stdout+r.stderr)
        except subprocess.TimeoutExpired:
            (self.out/f'{self.count:03d}-reboot-{system}.log').write_text('SSH timed out after one reboot request\n')
    def wait(self, system, previous_id=None, timeout=180):
        deadline=time.monotonic()+timeout;last=None
        while time.monotonic()<deadline:
            try:
                info=self.remote('probe') if system=='steamos' else self.native()
                if system=='steamos' and info['boot_id']==previous_id: raise ValueError('old SteamOS boot')
                return info
            except (OSError,ValueError,subprocess.SubprocessError) as error:last=repr(error)
            time.sleep(min(2,max(0,deadline-time.monotonic())))
        raise TimeoutError(f'{system} was not verified: {last}')


def execute(config, target, backend, out):
    started=time.monotonic();state={'target':target,'status':'fail','safe_to_release':False,'route':None}
    def update(**kw):state.update(kw);deck_run.save(out/'result.json',state)
    update()
    try:
        try: current=backend.remote('probe');system='steamos'
        except (OSError,ValueError,subprocess.SubprocessError): current=backend.native();system='dross'
        update(start_system=system)
        if system=='dross':
            update(route='direct' if target=='steamos' else 'via-steamos',phase='return-to-steamos')
            backend.reboot('dross')
            current=backend.wait('steamos',config['snapshot_boot_id'])
            restored=backend.remote('restore');update(return_evidence=restored)
            if target=='steamos':
                update(status='pass',safe_to_release=True,target_verified=True,phase='verified',boot_id=current['boot_id'],seconds=round(time.monotonic()-started,3));return state
        else:
            # Never repair unknown initial state; repair is restricted to an observed owned return.
            if current['raw_base64'] not in (config['raw_base64'],idle_state(config['raw_base64'],config['dross_entry'])):
                raise ValueError('initial EFI baseline differs')
            update(route='direct')
        number=config['dross_entry'] if target=='dross' else config['steamos_entry']
        materialized=False
        try:
            if target=='dross':
                update(phase='materialize-entry')
                made=backend.remote('materialize');materialized=True;update(materialized=made.get('materialized'))
                update(phase='verify-installed-image')
                installed=backend.verify_image();update(installed_image_evidence=installed)
            update(phase='select-one-shot')
            selected=backend.remote('select',number);update(selected=selected)
        except BaseException as error:
            # Never leave the entry the firmware would boot by default behind an unselected Dross.
            if materialized:
                try:update(retired=backend.remote('retire'))
                except BaseException as retire_error:update(retire_error=repr(retire_error))
            raise error
        backend.reboot('steamos')
        update(phase='verify-target')
        final=backend.wait(target,current['boot_id'])
        if target=='steamos':final=backend.remote('restore')
        # A verified Dross target intentionally retains the owned return BootNext.
        update(status='pass',safe_to_release=target=='steamos',target_verified=True,phase='verified',final=final,
               owned_return_armed=target=='dross',seconds=round(time.monotonic()-started,3))
    except BaseException as error:update(error=repr(error),seconds=round(time.monotonic()-started,3))
    return state


def lease_state(ticket):
    own=json.loads(subprocess.check_output(['gpuq','--on','deck','--json','status',str(ticket)],text=True,timeout=15)).get('you') or {}
    if own.get('id')!=int(ticket) or own.get('state')!='running':raise RuntimeError('active Deck lease unavailable')
    return own


LEGACY_LOCK=Path('/tmp/deck.lock')
READY_SECONDS=240     # from the verified Dross boot to the desktop's first app
PROBE_SECONDS=60      # the armed-boot receipt must stay continuous (native_boot_status allows 15 s of drift)


def hold(out,ticket,backend,source,seconds):
    """Holds a verified Dross boot: READY.json once its log shows the desktop ready (desktop_ready: the commit, a frame,
    the launcher's list and first app, nothing failed), then until RETURN or STOP, the lifetime or a gpuq yield. A
    desktop that fails or isn't ready within READY_SECONDS ends the hold, and the caller returns to SteamOS."""
    import desktop_ready
    started=time.monotonic();deadline=started+seconds;ready=False;probe=0;state={}
    # RETURN is an explicit request to the still-owning controller; no second lease is needed.
    while time.monotonic()<deadline and not any((out/name).exists() for name in ('RETURN','STOP')):
        if lease_state(ticket).get('yield_requested'):state['stop_reason']='gpuq yield requested';break
        if time.monotonic()>=probe:
            try:backend.native()
            except (OSError,ValueError,subprocess.SubprocessError) as error:
                state.update(stop_reason='Dross stopped answering',error=repr(error));break
            if not ready:
                ok,problems=desktop_ready.readiness(getattr(backend,'native_text',''),source)
                state['ready_problems']=problems
                if ok:
                    ready=True;state.update(desktop_ready=True,ready_unix=time.time())
                    deck_run.save(out/'READY.json',{'source':source,'ticket':int(ticket),'ready_unix':state['ready_unix']})
                elif any(p.startswith('failed: ') for p in problems) or time.monotonic()-started>READY_SECONDS:
                    state.update(desktop_ready=False,stop_reason='desktop not ready: '+'; '.join(problems));break
            probe=time.monotonic()+(PROBE_SECONDS if ready else 5)
        time.sleep(min(2,max(0,deadline-time.monotonic())))
    state.setdefault('desktop_ready',ready)
    state.setdefault('stop_reason','stop' if any((out/name).exists() for name in ('RETURN','STOP')) else 'lifetime')
    return state

def worker(cfg,target,out,hold_seconds,receipt_path=None):
    ticket=os.environ.get('GPUQ_TICKET','')
    if not ticket.isdigit():raise RuntimeError('worker must run inside gpuq')
    identity=controller_identity.inspect('deck');lease=lease_state(ticket)
    if lease.get('yield_requested'):raise RuntimeError('lease yielded before device custody')
    # This process owns the actual BSD flock used by the installed lockf utility throughout selection, dwell and recovery.
    lock=os.open(LEGACY_LOCK,os.O_RDWR|os.O_CREAT,0o600)
    result=None
    def stop(signum,frame):(out/'STOP').touch()
    handlers={s:signal.signal(s,stop) for s in (signal.SIGINT,signal.SIGTERM)}
    try:
        deadline=time.monotonic()+60
        while True:
            if time.monotonic()>=deadline or (out/'STOP').exists():raise TimeoutError('legacy Deck lock unavailable')
            try:
                fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
                held=os.fstat(lock)
                try:current=os.stat(LEGACY_LOCK)
                except FileNotFoundError:current=None
                if current is not None and (held.st_dev,held.st_ino)==(current.st_dev,current.st_ino):break
                os.close(lock);lock=os.open(LEGACY_LOCK,os.O_RDWR|os.O_CREAT,0o600)
                continue
            except BlockingIOError:
                if time.monotonic()>=deadline or (out/'STOP').exists():raise TimeoutError('legacy Deck lock is held')
                time.sleep(.2)
        deck_run.save(out/'custody.json',{'ticket':int(ticket),'identity':identity,'legacy_lock':'/tmp/deck.lock','lock_owner_pid':os.getpid(),'acquired_unix':time.time()})
        receipt=json.loads(receipt_path.read_text()) if receipt_path else None
        if receipt:validate_receipt(receipt,cfg,ticket,identity)
        backend=Backend(out,cfg,ticket,identity,receipt)
        result=execute(cfg,target,backend,out)
        if target=='dross' and result.get('target_verified'):
            deck_run.save(out/'TARGET-VERIFIED.json',result)
            result.update(hold(out,ticket,backend,cfg['native_source_commit'],hold_seconds))
            deck_run.save(out/'result.json',result)
            returned=out/'return-proof';returned.mkdir(mode=0o700)
            cleanup=execute(cfg,'steamos',Backend(returned,cfg,ticket,identity,receipt,backend.native_receipt),returned)
            result={**result,'safe_to_release':cleanup['safe_to_release'],'return':cleanup,
                    'status':'pass' if cleanup['status']=='pass' and result.get('desktop_ready') else 'fail',
                    'phase':'returned' if cleanup['safe_to_release'] else 'recovery-required'}
            deck_run.save(out/'result.json',result)
        if result is None or not result['safe_to_release']:hold_unsafe(out,ticket)
        return result
    finally:
        # A failure after acquiring custody retains both exclusions until verified recovery or HANDOFF.json.
        if (out/'custody.json').exists() and (result is None or not result.get('safe_to_release')):hold_unsafe(out,ticket)
        os.close(lock)
        for signum,handler in handlers.items():signal.signal(signum,handler)


def validate_config(cfg):
    """A session's config: the frozen boot target, the commit and the hash of the image installed on the card."""
    if cfg.get('format')!='dross-boot-target-v1' or not re.fullmatch('[0-9a-f]{40}',cfg.get('native_source_commit','')):raise ValueError('invalid prepared config')
    _,expected=freeze({'raw_base64':cfg['raw_base64'],'boot_id':cfg['snapshot_boot_id']},cfg['dross_entry'],cfg['steamos_entry'],cfg['token'])
    if any(cfg[k]!=expected[k] for k in ('policy_sha256','status_marker')):raise ValueError('policy/config identity differs')
    if not re.fullmatch('[0-9a-f]{64}',cfg.get('installed_efi_sha256','')):raise ValueError('prepared image provenance missing')


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('config',type=Path);p.add_argument('target',choices=['steamos','dross']);p.add_argument('out',type=Path)
    p.add_argument('--hold-seconds',type=int,default=600,help='Dross custody duration before automatic verified SteamOS return')
    p.add_argument('--return-session',action='store_true',help='request SteamOS return from this existing held session')
    p.add_argument('--worker',action='store_true',help=argparse.SUPPRESS)
    p.add_argument('--staging-receipt',type=Path)
    a=p.parse_args();cfg=json.loads(a.config.read_text());out=a.out.resolve()
    if a.return_session:
        if a.target!='steamos' or not (out/'custody.json').is_file() or not (out/'TARGET-VERIFIED.json').is_file():raise ValueError('no verified held Dross session')
        custody=json.loads((out/'custody.json').read_text());lease_state(custody['ticket'])
        if controller_identity.inspect('deck')!=custody['identity']:raise ValueError('session belongs to another controller')
        os.kill(custody['lock_owner_pid'],0)
        (out/'RETURN').touch();return 0
    validate_config(cfg)
    if not 1<=a.hold_seconds<=72000:raise ValueError('Dross custody must be bounded to 1..72000 seconds')
    if 'target' in out.parts:raise ValueError('retain evidence outside target')
    if a.worker:
        result=worker(cfg,a.target,out,a.hold_seconds,a.staging_receipt);print(json.dumps(result,indent=2));return 0 if result['status']=='pass' else 1
    identity=controller_identity.inspect('deck')
    out.mkdir(mode=0o700,parents=True,exist_ok=False);deck_run.save(out/'inputs.json',cfg);deck_run.save(out/'controller.json',identity)
    request=subprocess.run(['gpuq','--on','deck','--json','request','choose Deck '+a.target,'--est',str(math.ceil((a.hold_seconds+900)/60)),'--owner','dross boot target'],capture_output=True,text=True,check=True,timeout=30)
    reply=json.loads(request.stdout);ticket=int(reply['ticket']['id']);deck_run.save(out/'ticket.json',reply)
    run_prepared.await_lease('deck',ticket,out,out/'STOP')
    if controller_identity.inspect('deck')!=identity:raise RuntimeError('registered controller changed while waiting')
    command=['gpuq','--on','deck','run',str(ticket),'--',sys.executable,str(Path(__file__).resolve()),str(a.config.resolve()),a.target,str(out),'--worker','--hold-seconds',str(a.hold_seconds)]
    if a.staging_receipt:command+=['--staging-receipt',str(a.staging_receipt.resolve())]
    deck_run.save(out/'command.json',command)
    old={s:signal.signal(s,lambda signum,frame:(out/'STOP').touch()) for s in (signal.SIGINT,signal.SIGTERM)}
    try:
        with (out/'controller.log').open('wb') as log:subprocess.run(command,stdout=log,stderr=subprocess.STDOUT)
    finally:
        for signum,handler in old.items():signal.signal(signum,handler)
    result=json.loads((out/'result.json').read_text())
    if not result.get('safe_to_release'):raise RuntimeError('verified return missing; retain lease')
    own=lease_state(ticket)
    command=['gpuq','--on','deck','yield',str(ticket)] if own.get('yield_requested') else ['gpuq','--on','deck','release',str(ticket),'-r','boot target verified; SteamOS and exact EFI restoration verified']
    subprocess.run(command,check=True,timeout=30)
    print(json.dumps(result,indent=2));return 0 if result['status']=='pass' else 1

if __name__=='__main__':sys.exit(main())
