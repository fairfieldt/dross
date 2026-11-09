#!/usr/bin/env python3
"""Run retained RV64 cohort inputs on the KVM host that holds them, with a remote bounded watchdog."""
import json
import os
import platform
from pathlib import Path
import shlex
import subprocess
import sys
import time
import run_manifest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT/'rv64'))
try:
    import cohort
finally:
    sys.path.remove(str(ROOT/'rv64'))

REMOTE = r'''
import hashlib,json,os,selectors,signal,subprocess,sys,time
args=json.loads(sys.argv[1]);files=args['files']
def alarm(signum, frame): raise TimeoutError('remote overall deadline')
signal.signal(signal.SIGALRM, alarm);signal.alarm(args['seconds']+20)
for item in files:
 p=item['path'];f=open(p,'rb');h=hashlib.file_digest(f,'sha256').hexdigest()
 if h!=item['sha256'] or os.stat(p).st_size!=item['size']:raise ValueError('input changed: '+p)
command=['nice','-n','19','ionice','-c','3']+args['command']
child=subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,start_new_session=True)
sel=selectors.DefaultSelector();sel.register(child.stdout,selectors.EVENT_READ);deadline=time.monotonic()+args['seconds'];tail=b'';reason='deadline'
try:
 while time.monotonic()<deadline:
  if not sel.select(min(1,max(0,deadline-time.monotonic()))):
   if child.poll() is not None:reason='exit';break
   continue
  chunk=os.read(child.stdout.fileno(),65536)
  if not chunk:reason='exit';break
  sys.stdout.buffer.write(chunk);sys.stdout.buffer.flush();tail=(tail+chunk)[-4096:]
  if b'rv64: shutdown unavailable; halted (success)' in tail or b'system: exit requested by init with code 0' in tail:
   reason='guest-completion-marker';break
finally:
 signal.alarm(0)
 sel.close()
 if child.poll() is None:
  try:os.killpg(child.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:child.wait(timeout=5)
  except subprocess.TimeoutExpired:
   try:os.killpg(child.pid,signal.SIGKILL)
   except ProcessLookupError:pass
   child.wait(timeout=5)
print('\nDROSS_COHORT_RESULT='+json.dumps({'stop_reason':reason,'exit_code':child.returncode}),flush=True)
'''


def run(manifest_path, out):
    began=time.monotonic();manifest=run_manifest.verify(json.loads(manifest_path.read_text()))
    if manifest['target']!='cohort-vm' or manifest['profile'] not in ('cohort-boot','cohort-desktop-lifecycle') or len(manifest['artifacts'])!=2:
        raise ValueError('cohort-vm requires a supported finite cohort profile and Image then bundle')
    # QEMU runs where the inputs are: one host, with KVM.
    hosts={(run_manifest.remote(e['path']) or (None,))[0] for e in manifest['artifacts']}
    if len(hosts)!=1 or None in hosts:
        raise ValueError('cohort VM inputs must be retained on one KVM host, as HOST:/path')
    host=hosts.pop()
    out=out.resolve()
    if 'target' in out.parts:raise ValueError('results must be outside target')
    out.mkdir(parents=True,mode=0o700,exist_ok=False)
    (out/'inputs.json').write_text(json.dumps(manifest,indent=2)+'\n')
    files=[{**entry,'path':run_manifest.remote(entry['path'])[1]} for entry in manifest['artifacts']]
    command=cohort.prepared_qemu_command(files[0]['path'],files[1]['path'])
    args={'command':command,'files':files,'seconds':manifest['duration_seconds']}
    ssh=['ssh','-T','-oBatchMode=yes','-oConnectTimeout=5',host,
         shlex.join(['python3','-u','-c',REMOTE,json.dumps(args,separators=(',',':'))])]
    result={'target':'cohort-vm','profile':manifest['profile'],'source_commit_claimed':manifest['source_commit_claimed'],
            'source_provenance':'declared source; origin not independently verified','status':'fail',
            'command':command,'preparation_seconds':round(time.monotonic()-began,3),
            'controller_host':platform.node(),
            'controller_source_sha256':{p.name:run_manifest.digest(p) for p in [Path(__file__),ROOT/'rv64/cohort.py']}}
    run_started=time.monotonic()
    try:
        with (out/'uart.log').open('wb') as log, (out/'ssh.stderr').open('wb') as errors:
            try:r=subprocess.run(ssh,stdin=subprocess.DEVNULL,stdout=log,stderr=errors,timeout=manifest['duration_seconds']+30)
            except subprocess.TimeoutExpired:raise RuntimeError('SSH deadline exceeded; remote watchdog remains bounded')
        text=(out/'uart.log').read_text(errors='replace')
        matches=[line.removeprefix('DROSS_COHORT_RESULT=') for line in text.splitlines() if line.startswith('DROSS_COHORT_RESULT=')]
        if len(matches)!=1:raise RuntimeError('remote QEMU completion receipt missing')
        result['remote']=json.loads(matches[0]);result['ssh_exit_code']=r.returncode
        required=['rv-desktop: build '+manifest['source_commit_claimed']]
        if manifest['profile']=='cohort-boot':
            required+=['init: all checks passed']
        else:
            # Existing rv64/run.py desktop gates plus the retained RAM lifecycle's
            # Unix and owned-process cleanup gates. This is a distinct profile.
            required+=[
                'rv-desktop: shared-window snapshots and framebuffer presentation PASS',
                'rv-desktop: native terminal first frame acknowledged PASS',
                'physical DMA pin, rollback and quiescent reclamation passed',
                'launcher: owned session children reaped PASS',
                'rv-desktop: Unix server stopped',
                'rv-desktop: desktop account charge 0',
                'rv-desktop: compositor, terminal and surface reclamation PASS',
            ]
        result['missing']=[marker for marker in required if marker not in text]
        result['failures']=[marker for marker in ('panic on cpu','init: panic','halted (failure)') if marker in text]
        if r.returncode==0 and result['remote']['stop_reason']=='guest-completion-marker' and result['remote'].get('exit_code') in (0,-15) and not result['missing'] and not result['failures']:
            result['status']='pass'
    except BaseException as error:
        result['error']=repr(error);raise
    finally:
        result['run_seconds']=round(time.monotonic()-run_started,3)
        result['invocation_seconds']=round(time.monotonic()-began,3)
        (out/'result.json').write_text(json.dumps(result,indent=2)+'\n')
    return result
