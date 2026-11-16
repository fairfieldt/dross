#!/usr/bin/env python3
"""Finite leased Indite/Enlight EFI boot; all host mutations run through gpuq."""
import base64
import json
import os
from pathlib import Path
import re
import shlex
import signal
import subprocess
import sys
import time
import deck_run
import run_manifest
from ownership import hold_unsafe

HERE = Path(__file__).resolve().parent


def remote_program():
    grub = base64.b64encode((HERE/'mac_grub.py').read_bytes()).decode()
    remote = base64.b64encode((HERE/'mac_remote.py').read_bytes()).decode()
    return ("import base64;g={'__name__':'mac_grub'};"
            f"exec(compile(base64.b64decode({grub!r}),'mac_grub.py','exec'),g);"
            "h={'__name__':'__main__','current_entry':g['current_entry'],'default_entry':g['default_entry'],'custom_cfg_state':g['custom_cfg_state'],'current_custom_cfg_state':g['current_custom_cfg_state'],'audit_includes':g['audit_includes']};"
            f"exec(compile(base64.b64decode({remote!r}),'mac_remote.py','exec'),h)")


class Backend:
    def __init__(self, out, target, ticket):
        self.out, self.target, self.ticket = out, target, ticket
        self.host = ['ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-oConnectTimeout=5', target+'.tdf.sh']
        ip = {'indite':'192.168.0.66', 'enlight':'192.168.0.252'}[target]
        self.native = ['ssh','-T','-F','/dev/null','-oIdentityAgent=none','-oIdentitiesOnly=yes',
            '-oStrictHostKeyChecking=yes','-oBatchMode=yes','-oConnectTimeout=3',
            '-oHostKeyAlias=[192.168.0.206]:2222',
            '-oUserKnownHostsFile='+str(Path.home()/'.config/dross/deck-ssh/known_hosts'),
            '-i',str(Path.home()/'.config/dross/deck-ssh/client'),'-p','22','root@'+ip]

    def action(self, action, config, image=None):
        remote = shlex.join(['sudo','-n','python3','-c',remote_program(),
                             action,json.dumps(config,separators=(',',':'))])
        with (self.out/(action+'.stderr')).open('ab') as errors:
            if image and run_manifest.remote(image):
                with (self.out/'artifact-producer.stderr').open('ab') as producer_errors:
                    p = subprocess.Popen(run_manifest.fetch_command(image),stdout=subprocess.PIPE,stderr=producer_errors)
                    try:
                        r = subprocess.run(self.host+[remote],stdin=p.stdout,stdout=subprocess.PIPE,stderr=errors,timeout=240)
                        p.stdout.close(); code=p.wait(timeout=15)
                        if r.returncode == 255: raise deck_run.RemoteUncertain(action+' SSH disconnected')
                        if code: raise RuntimeError('artifact producer failed')
                    finally:
                        if p.stdout and not p.stdout.closed:p.stdout.close()
                        if p.poll() is None:p.kill();p.wait()
            elif image:
                with Path(image).open('rb') as stream:
                    r = subprocess.run(self.host+[remote],stdin=stream,stdout=subprocess.PIPE,stderr=errors,timeout=240)
            else:
                r = subprocess.run(self.host+[remote],stdout=subprocess.PIPE,stderr=errors,timeout=180)
        (self.out/(action+'.stdout')).write_bytes(r.stdout)
        if r.returncode == 255: raise deck_run.RemoteUncertain(action+' SSH disconnected')
        if r.returncode: raise RuntimeError(action+' failed; see stderr')
        return json.loads(r.stdout)

    def power_cycle(self):
        # indite powers on when AC returns (AFTERG3_EN cleared at boot); enlight's plug is computer1*.
        names = {'indite': ('Quadra Power Off', 'Quadra Power On'), 'enlight': ('computer1poweroff', 'computer1poweron')}
        return deck_run.plug_cycle(*names[self.target], 12, self.out)

    def reboot(self):
        command = shlex.join(['sudo','-n','reboot'])
        try:
            r=subprocess.run(self.host+[command],capture_output=True,timeout=12)
            (self.out/'reboot.log').write_bytes(r.stdout+r.stderr)
            return {'exit_code':r.returncode,'ambiguous':r.returncode!=0}
        except subprocess.TimeoutExpired: return {'timeout':True,'ambiguous':True}

    def observe(self, old, source, seconds, interrupted):
        deadline=time.monotonic()+seconds; native=False; native_source=None; old_live=False; count=0; failures=set()
        host_command=shlex.join(['sh','-c','hostname; cat /proc/sys/kernel/random/boot_id'])
        while time.monotonic()<deadline:
            if not interrupted():
                try:
                    r=subprocess.run(self.native+['printf "DROSS_NONCE_%s\\n" "$((334+5))"; cat /etc/dross-build.json; /usr/bin/logdump'],capture_output=True,timeout=8)
                    if r.returncode==0 and b'DROSS_NONCE_339' in r.stdout:
                        (self.out/f'native-{count}.log').write_bytes(r.stdout+r.stderr)
                        output=r.stdout.decode(errors='replace')
                        failures.update(x for x in ('panic on cpu','kernel fault','checks FAILED','BadElf') if x in output)
                        lines=output.splitlines()
                        try:native_source=json.JSONDecoder().raw_decode('\n'.join(lines[1:]).lstrip())[0].get('source_sha')
                        except (ValueError,IndexError,AttributeError):native_source=None
                        native=True
                except subprocess.TimeoutExpired:pass
            try:
                r=subprocess.run(self.host+[host_command],capture_output=True,text=True,timeout=8); lines=r.stdout.splitlines()
                if r.returncode==0 and len(lines)==2 and lines[0]==self.target and re.fullmatch('[0-9a-f-]{36}',lines[1]):
                    if lines[1]!=old:return {'returned':True,'boot_id':lines[1],'native_seen':native,'native_source':native_source,'source_matches':native_source==source,'native_failures':sorted(failures)}
                    old_live=True
                else:old_live=False
            except subprocess.TimeoutExpired:old_live=False
            count+=1;time.sleep(2)
        return {'returned':False,'old_linux_responsive':old_live,'native_seen':native,'native_source':native_source,'source_matches':native_source==source,'native_failures':sorted(failures)}


def main():
    manifest=json.loads(Path(sys.argv[1]).read_text());out=Path(sys.argv[2]);ticket=int(sys.argv[3]);target=manifest['target']
    if os.environ.get('GPUQ_TICKET')!=str(ticket):raise RuntimeError('must remain inside the controller lease for the entire lifecycle')
    stopped=[False];last=[0.0]
    def stop(signum,frame):stopped[0]=True
    signal.signal(signal.SIGINT,stop);signal.signal(signal.SIGTERM,stop)
    def interrupted():
        if stopped[0] or (out/'STOP').exists() or (manifest.get('profile')=='indite-installed' and (out.parent/'STOP').exists()):return True
        if time.monotonic()-last[0]<15:return False
        last[0]=time.monotonic()
        try:
            r=subprocess.run(['gpuq','--on',target,'--json','status',str(ticket)],capture_output=True,text=True,timeout=12,check=True)
            own=json.loads(r.stdout).get('you') or {}
            if own.get('id')!=ticket or own.get('state')!='running' or own.get('yield_requested'):stopped[0]=True
        except (OSError,ValueError,subprocess.SubprocessError):stopped[0]=True
        return stopped[0]
    result=None
    if manifest.get('profile')=='indite-installed':
        import mac_installed
        backend=mac_installed.Backend(out,ticket,mac_installed.receipt_for(manifest),manifest['duration_seconds'])
        check=lambda:interrupted() and not backend.session_stopped_normally
    else:
        backend=Backend(out,target,ticket);check=interrupted
    try:result=deck_run.execute(manifest,manifest['artifacts'][0]['path'],out,backend,check)
    finally:
        if result is None or not result['safe_to_release']:hold_unsafe(out,ticket)
    return 0 if result['status']=='pass' else 1

if __name__=='__main__':sys.exit(main())
