"""Bounded native Pi/daemon checks using only a private loopback protocol fixture."""
import io
import json
import os
from pathlib import Path
import shlex
import subprocess
import tarfile
import time
import uuid

import controller_identity
import deck_run
import run_manifest

HERE = Path(__file__).resolve().parent
TESTS = HERE.parent/'linux/pi/tests'
MARKERS = ('DROSS-PI-SELECTION PASS', 'DROSS-WEBB-OWNED PASS', 'DROSS-WEBB-PI PASS', 'DROSS-PI-CLEANUP PASS')

SELECTION = r'''import fs from 'node:fs';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
const home=process.env.DROSS_PI_QUAL_HOME+'/selection';fs.mkdirSync(home,{recursive:true});
const env={HOME:home,PATH:'/usr/bin:/bin',PI_CODING_AGENT_DIR:home+'/agent',WEBB3_STATE_DIR:home+'/webb',PI_TELEMETRY_DISABLED:'1',WEBB3_AGENT_TOOLS:'0'};
const child=spawn('/usr/bin/pi',['--mode','rpc','--provider','openai-codex','--model','gpt-6.1-sol','--session-dir',home+'/sessions','--no-extensions','--no-skills'],{env,cwd:home,stdio:['pipe','pipe','pipe']});
let errors='';child.stderr.on('data',data=>{errors=(errors+data).slice(-65536);});
const state=new Promise((resolve,reject)=>{
 const timer=setTimeout(()=>reject(Error('model selection RPC timed out')),30000);
 createInterface({input:child.stdout}).on('line',line=>{try{const value=JSON.parse(line);if(value.id==='selection'){clearTimeout(timer);value.success?resolve(value.data):reject(Error('model selection refused'));}}catch{}});
 child.once('error',error=>{clearTimeout(timer);reject(error);});child.stdin.write(JSON.stringify({id:'selection',type:'get_state'})+'\n');
});
try{const value=await state;assert.equal(value.model?.id,'gpt-6.1-sol');assert.equal(value.model?.provider,'openai-codex');console.log('DROSS-PI-SELECTION PASS openai-codex/gpt-6.1-sol without a provider turn');}
finally{if(child.exitCode===null&&child.signalCode===null){await new Promise((resolve,reject)=>{const timer=setTimeout(()=>reject(Error('selection child did not stop')),10000);child.once('exit',()=>{clearTimeout(timer);resolve();});child.kill('SIGTERM');});}}
'''

CLEANUP = r'''}finally{
 const stop=async(child,label)=>{
  if(!child||child.exitCode!==null||child.signalCode!==null)return;
  await new Promise((resolve,reject)=>{const timer=setTimeout(()=>reject(Error(label+' did not stop')),10000);child.once('exit',()=>{clearTimeout(timer);resolve();});child.kill('SIGTERM');});
 };
 // Only endpoint PIDs written under this new private fixture directory are owned.
 const workers=home+'/state/workers';
 if(fs.existsSync(workers))for(const entry of fs.readdirSync(workers)){
  const endpoint=workers+'/'+entry+'/endpoint.json';
  if(fs.existsSync(endpoint))ownedPids.add(JSON.parse(fs.readFileSync(endpoint,'utf8')).pid);
 }
 const state=pid=>{
  try{process.kill(pid,0);}catch(error){if(error.code==='ESRCH')return 'gone';throw error;}
  try{const text=fs.readFileSync('/proc/'+pid+'/stat','utf8');return text.slice(text.lastIndexOf(')')+2).split(' ')[0];}
  catch(error){if(error.code==='ENOENT')return 'gone';throw error;}
 };
 const reap=[];
 for(const pid of ownedPids){
  assert.ok(Number.isInteger(pid)&&pid>1,'invalid private worker PID');
  if(pid===process.pid||pid===pi?.pid||pid===daemon?.pid)continue;
  try{process.kill(pid,'SIGTERM');}catch(error){if(error.code!=='ESRCH')throw error;}
  let stopped=false;let observed;
  for(let n=0;n<100;n++){observed=state(pid);if(observed==='gone'||observed==='Z'){stopped=true;break;}await new Promise(r=>setTimeout(r,100));}
  assert.ok(stopped,'private owned worker did not stop');
  console.log('DROSS-PI-WORKER-EXIT '+JSON.stringify({pid,state:observed}));reap.push(pid);
 }
 await stop(pi,'private pi');await provider.close();await stop(daemon,'private daemon');
 // A detached worker's exited child remains a zombie until its private parent
 // exits/reaps it. Require actual disappearance after that parent has stopped.
 for(const pid of reap){
  let gone=false;
  for(let n=0;n<100;n++){if(state(pid)==='gone'){gone=true;break;}await new Promise(r=>setTimeout(r,100));}
  assert.ok(gone,'private owned worker was not reaped');
  console.log('DROSS-PI-WORKER-REAP '+JSON.stringify({pid,state:'gone'}));
 }
 for(const client of server.clients)client.terminate();await new Promise(r=>server.close(r));fs.closeSync(logs);
 console.log('DROSS-PI-CLEANUP PASS only private workers and direct children stopped');
}
'''


def fixture():
    text=(TESTS/'webb.mjs').read_text()
    changes={"const home=process.env.DROSS_PI_FIXTURE_HOME||'/root/webb-test';":"const home=process.env.DROSS_PI_QUAL_HOME;assert.ok(home?.startsWith('/tmp/dross-pi-'));",
             " if(msg.t==='presence')for(const entry of msg.sessions)if(entry.pid)ownedPids.add(entry.pid);\n":'',
             "daemon=spawn('/opt/pi/webb3-daemon'":"daemon=spawn('/usr/bin/webb3-daemon'"}
    for before,after in changes.items():
        if text.count(before)!=1: raise ValueError('review changed canonical Pi fixture before physical use')
        text=text.replace(before,after,1)
    if text.count('}finally{')!=1: raise ValueError('canonical fixture cleanup changed')
    text=text.split('}finally{',1)[0]+CLEANUP
    return {'mcp-diagnostic.mjs':(TESTS/'mcp-diagnostic.mjs').read_bytes(),
            'provider.mjs':(TESTS/'provider.mjs').read_bytes(),'webb.mjs':text.encode(),
            'selection.mjs':SELECTION.encode(),'run.mjs':b"await import('./selection.mjs');await import('./webb.mjs');\n"}


def lease(target,ticket):
    if os.environ.get('GPUQ_TICKET')!=str(ticket):raise RuntimeError('offline Pi check requires existing whole-device lease')
    controller_identity.inspect(target)
    result=subprocess.run(['gpuq','--on',target,'--json','status',str(ticket)],capture_output=True,text=True,check=True,timeout=30)
    own=json.loads(result.stdout).get('you') or {}
    if own.get('id')!=ticket or own.get('state')!='running' or own.get('yield_requested'):
        raise RuntimeError('offline Pi check cannot start after lease yield')


def qualify(native_ssh_argv,out,source,target,ticket):
    lease(target,ticket);out=Path(out);out.mkdir(mode=0o700,parents=True,exist_ok=False)
    native=list(native_ssh_argv)
    result=subprocess.run(native+['cat /etc/dross-build.json; cat /proc/version'],capture_output=True,timeout=12,check=True)
    text=result.stdout.decode().lstrip();report,end=json.JSONDecoder().raw_decode(text)
    if report.get('source_sha')!=source or 'dross' not in text[end:]:
        raise ValueError('offline Pi check is not running the requested native cohort')
    (out/'native-source.log').write_bytes(result.stdout)
    token=uuid.uuid4().hex;base='/tmp/dross-pi-'+token;files=fixture()
    files['env.cjs']=("const a=require('node:assert/strict');a.equal(process.env.HOME,'/root');"
        "a.equal(process.env.PI_CODING_AGENT_DIR,'/data/home/.pi/agent');"
        "a.equal(process.env.WEBB3_STATE_DIR,'/data/home/.local/state/webb3');"
        "console.log('DROSS-PI-DEFAULT-ENV PASS');\n").encode()
    stream=io.BytesIO()
    with tarfile.open(fileobj=stream,mode='w') as archive:
        for name,data in files.items():
            (out/name).write_bytes(data);info=tarfile.TarInfo(name);info.size=len(data);info.mode=0o600
            archive.addfile(info,io.BytesIO(data))
    command='mkdir -m 700 '+shlex.quote(base)+' && busybox tar -x -C '+shlex.quote(base)
    result=subprocess.run(native+[command],input=stream.getvalue(),capture_output=True,timeout=20)
    (out/'upload.log').write_bytes(result.stdout+result.stderr);result.check_returncode()
    versions=[('pi','env -i HOME=/root PATH=/usr/bin:/bin NODE_OPTIONS='+shlex.quote('--require='+base+'/env.cjs')+' /usr/bin/pi --version'),
              ('daemon','env -i HOME=/root PATH=/usr/bin:/bin /bin/sh -x /usr/bin/webb3-daemon --version')]
    version_results={};version_logs=[];version_timing={}
    for label,command in versions:
        started=time.monotonic()
        try:
            result=subprocess.run(native+[command],capture_output=True,timeout=30)
            captured=result.stdout+result.stderr
        except subprocess.TimeoutExpired as error:
            captured=(error.stdout or b'')+(error.stderr or b'')
            version_timing[label]={'elapsed_seconds':time.monotonic()-started,'limit_seconds':30,'status':'timeout'}
            deck_run.save(out/'entrypoints-timing.json',version_timing)
            (out/('entrypoints-'+label+'.log')).write_bytes(captured)
            version_logs.append(('BEGIN '+label+' TIMEOUT\n').encode()+captured)
            (out/'entrypoints.log').write_bytes(b'\n'.join(version_logs))
            raise
        (out/('entrypoints-'+label+'.log')).write_bytes(captured)
        version_timing[label]={'elapsed_seconds':time.monotonic()-started,'limit_seconds':30,'status':'pass' if result.returncode==0 else 'fail'}
        deck_run.save(out/'entrypoints-timing.json',version_timing)
        version_logs.append(('BEGIN '+label+'\n').encode()+captured)
        (out/'entrypoints.log').write_bytes(b'\n'.join(version_logs))
        result.check_returncode();version_results[label]=result
    if (b'DROSS-PI-DEFAULT-ENV PASS' not in version_results['pi'].stdout or b'1.3.0' not in version_results['pi'].stdout or
        b'/data/home/.pi/agent' not in version_results['daemon'].stderr or b'/data/home/.local/state/webb3' not in version_results['daemon'].stderr):
        raise RuntimeError('native Pi/daemon default state directories differ')
    lease(target,ticket)
    command=shlex.join(['env','-i','HOME='+base+'/work','PATH=/usr/bin:/bin','DROSS_PI_QUAL_HOME='+base+'/work',
                       'PI_TELEMETRY_DISABLED=1','/opt/pi/node',base+'/run.mjs'])
    task_error=None
    try:
        result=subprocess.run(native+[command],capture_output=True,timeout=220)
        (out/'offline-task.log').write_bytes(result.stdout+result.stderr)
    except subprocess.TimeoutExpired as error:
        task_error=error
        (out/'offline-task.log').write_bytes((error.stdout or b'')+(error.stderr or b''))
    # Preserve private diagnostics before normal Linux return clears guest RAM,
    # including a failed worker's stderr and readable synthetic conversations.
    collect=('cd '+shlex.quote(base)+'\nset --\n'
        'for name in work/daemon.log work/owned-pi.log work/agent.txt work/pi/sessions work/selection; do\n'
        '  if [ -e "$name" ]; then set -- "$@" "$name"; fi\ndone\n'
        '[ "$#" -gt 0 ] && busybox tar -c "$@"')
    collected=False
    with (out/'private-fixture-logs.tar').open('xb') as output,(out/'private-fixture-logs.stderr').open('wb') as errors:
        try:
            saved=subprocess.run(native+[collect],stdout=output,stderr=errors,timeout=30)
            collected=saved.returncode==0
        except subprocess.TimeoutExpired as error: errors.write(str(error).encode())
    if task_error: raise task_error
    result.check_returncode();text=result.stdout.decode(errors='replace')
    missing=[marker for marker in MARKERS if marker not in text]
    if missing:raise RuntimeError('offline Pi task missing proof: '+', '.join(missing))
    if not collected:raise RuntimeError('private offline-task diagnostics were not retained')
    receipt={'passed':True,'source':source,'target':target,'guest_private_root':base,
             'default_entrypoints_verified':True,'offline_owned_task_verified':True,
             'requested_model_selected_without_provider_turn':True,'live_provider_calls':False,
             'private_child_cleanup_verified':True,'fixture_sources':{name:run_manifest.digest(out/name) for name in files}}
    receipt['private_fixture_logs_sha256']=run_manifest.digest(out/'private-fixture-logs.tar')
    deck_run.save(out/'receipt.json',receipt);return receipt
