#!/usr/bin/env python3
"""Select and verify a prepared Deck boot target, under gpuq and /tmp/deck.lock.

Run via gpuq --on deck run TICKET -- lockf -t 3600 /tmp/deck.lock python3 ...
The prepared image must already be installed at the exact captured Dross entry.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time
from boot_return_policy import GUID, key
import deck_run
from ownership import hold_unsafe

# Remote code has no media access. Its only writes select BootNext and narrowly
# remove a firmware-reinserted owned entry from BootOrder after verified return.
REMOTE = r'''
import base64,json,re,subprocess
from pathlib import Path
GUID='8be4df61-93ca-11d2-aa0d-00e098032b8c'
def key(n):return n+'-'+GUID
def raw():
 return {p.name:base64.b64encode(p.read_bytes()).decode() for p in Path('/sys/firmware/efi/efivars').iterdir() if re.fullmatch(r'(Boot[0-9A-Fa-f]{4}|BootCurrent|BootOrder|BootNext|Timeout)-'+GUID,p.name)}
def call(args):
 r=subprocess.run(args,capture_output=True,text=True,timeout=20,check=True);return r.stdout
def report():return dict(raw_base64=raw(),boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip(),hostname=Path('/etc/hostname').read_text().strip())
'''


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


class Backend:
    def __init__(self, out, config): self.out=out;self.config=config;self.count=0
    def remote(self, action, number=None):
        self.count+=1;code=REMOTE+'\ncfg='+repr(self.config)+'\n'
        if action=='probe': code+='print(json.dumps(report()))\n'
        elif action=='select':
            code+='''
assert raw()==cfg['raw_base64'],'EFI preflight changed'
number=NUMBER
call(['efibootmgr','--bootnext',number])
a=raw();e=dict(cfg['raw_base64']);e[key('BootNext')]=base64.b64encode(bytes.fromhex('07000000')+int(number,16).to_bytes(2,'little')).decode()
assert a==e,'BootNext readback or unrelated variables changed'
print(json.dumps(report()))
'''.replace('NUMBER',repr(number))
        elif action=='restore':
            # Use the same pure, locally tested function on the remote snapshot.
            import inspect
            code+='\n'+inspect.getsource(repair_plan)+'''
before=raw();plan=repair_plan(before,cfg['raw_base64'],cfg['dross_entry'])
if plan is not None:call(['efibootmgr','--bootorder',plan])
a=report();assert a['raw_base64']==cfg['raw_base64'],'exact EFI restoration failed'
print(json.dumps(dict(**a,before_raw_base64=before,removed_sole_owned_BootOrder_inclusion=plan is not None)))
'''
        else: raise ValueError('unknown action')
        command=shlex.join(['sudo','-n','python3','-c',code])
        r=subprocess.run(deck_run.STEAMOS+[command],capture_output=True,timeout=45)
        prefix=f'{self.count:03d}-{action}'
        (self.out/(prefix+'.stdout')).write_bytes(r.stdout);(self.out/(prefix+'.stderr')).write_bytes(r.stderr)
        r.check_returncode();return json.loads(r.stdout)
    def native(self):
        self.count+=1
        r=subprocess.run(deck_run.NATIVE+['cat /etc/dross-build.json; /usr/bin/logdump'],capture_output=True,timeout=12)
        (self.out/f'{self.count:03d}-native.log').write_bytes(r.stdout+r.stderr)
        r.check_returncode();text=r.stdout.decode(errors='replace')
        source=json.JSONDecoder().raw_decode(text.lstrip())[0]['source_sha']
        if source!=self.config['native_source_commit'] or self.config['status_marker'] not in text:
            raise ValueError('native source or loader-armed status missing')
        if any(x in text for x in ('panic on cpu','kernel fault','checks FAILED','BadElf')):
            raise ValueError('native failure marker')
        return {'source_commit':source,'loader_status':self.config['status_marker']}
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
                update(status='pass',safe_to_release=True,phase='verified',boot_id=current['boot_id']);return state
        else:
            # Never repair unknown initial state; repair is restricted to an observed owned return.
            if current['raw_base64']!=config['raw_base64']: raise ValueError('initial EFI baseline differs')
            update(route='direct')
        number=config['dross_entry'] if target=='dross' else config['steamos_entry']
        update(phase='select-one-shot')
        selected=backend.remote('select',number);update(selected=selected)
        backend.reboot('steamos')
        update(phase='verify-target')
        final=backend.wait(target,current['boot_id'])
        if target=='steamos':final=backend.remote('restore')
        # A verified Dross target intentionally retains the owned return BootNext.
        update(status='pass',safe_to_release=True,phase='verified',final=final,
               owned_return_armed=target=='dross',seconds=round(time.monotonic()-started,3))
    except BaseException as error:update(error=repr(error),seconds=round(time.monotonic()-started,3))
    return state


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('config',type=Path);p.add_argument('target',choices=['steamos','dross']);p.add_argument('out',type=Path)
    a=p.parse_args();cfg=json.loads(a.config.read_text())
    if cfg.get('format')!='dross-boot-target-v1' or not re.fullmatch('[0-9a-f]{40}',cfg.get('native_source_commit','')):
        raise ValueError('invalid prepared config')
    if not re.fullmatch('[0-9a-f]{64}',cfg.get('installed_efi_sha256','')):raise ValueError('prepared image provenance missing')
    ticket=os.environ.get('GPUQ_TICKET','')
    if not ticket.isdigit():raise RuntimeError('run under gpuq and the legacy Deck lock')
    lease=json.loads(subprocess.check_output(['gpuq','--on','deck','--json','status',ticket],text=True,timeout=15)).get('you') or {}
    if lease.get('id')!=int(ticket) or lease.get('state')!='running' or lease.get('yield_requested'):
        raise RuntimeError('active Deck lease unavailable')
    out=a.out.resolve()
    if 'target' in out.parts:raise ValueError('retain evidence outside target')
    out.mkdir(mode=0o700,parents=True,exist_ok=False)
    deck_run.save(out/'inputs.json',cfg)
    result=None
    try:result=execute(cfg,a.target,Backend(out,cfg),out);print(json.dumps(result,indent=2))
    finally:
        if result is None or not result['safe_to_release']:hold_unsafe(out,ticket)
    return 0 if result['status']=='pass' else 1

if __name__=='__main__':sys.exit(main())
