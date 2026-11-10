"""Install only Pi-owned files inside an existing whole-device lease."""
import base64
import json
import os
from pathlib import Path
import shlex
import subprocess
import uuid

import controller_identity
import deck_run
import run_manifest

HERE = Path(__file__).resolve().parent
TOOLS = HERE.parent/'desktop/tools'


def program():
    runtime = base64.b64encode((TOOLS/'pi_runtime.py').read_bytes()).decode()
    remote = base64.b64encode((HERE/'pi_data_remote.py').read_bytes()).decode()
    locks = {name:base64.b64encode((HERE.parent/'linux/pi'/name).read_bytes()).decode()
             for name in ('package-lock.json','packages.lock')}
    return ("import base64,json,sys;from pathlib import Path;"
        "c=json.loads(sys.argv[1]);p=Path('/run')/('dross-pi-locks-'+c['token']);p.mkdir(mode=0o700);"
        f"locks={locks!r};"+
        "[(p/name).write_bytes(base64.b64decode(value)) for name,value in locks.items()];"
        "g={'__name__':'pi_runtime','__file__':'/run/desktop/tools/pi_runtime.py'};"
        f"exec(compile(base64.b64decode({runtime!r}),'pi_runtime.py','exec'),g);g['LOCKS']=p;"
        "h={'__name__':'pi_data_remote','PiRuntime':g['PiRuntime']};"
        f"exec(compile(base64.b64decode({remote!r}),'pi_data_remote.py','exec'),h);"
        "h['main']();[(p/name).unlink() for name in locks];p.rmdir()")


def operate(target,ticket,out,ssh_argv,runtime_source,runtime_sha256,mode):
    if target != 'indite': raise ValueError('use install_tree within the existing guarded Deck SD mount')
    if os.environ.get('GPUQ_TICKET') != str(ticket): raise RuntimeError('requires existing controller lease')
    controller_identity.inspect(target)
    status = subprocess.run(['gpuq','--on',target,'--json','status',str(ticket)],capture_output=True,text=True,check=True,timeout=30)
    own = json.loads(status.stdout).get('you') or {}
    if own.get('id') != ticket or own.get('state') != 'running' or own.get('yield_requested'):
        raise RuntimeError('Pi installation requires a running lease without a yield request')
    artifact = run_manifest.artifact_info(runtime_source)
    if artifact['sha256'] != runtime_sha256 or not 1 <= artifact['size'] <= 512<<20:
        raise ValueError('Pi runtime source hash/size mismatch')
    out = Path(out); out.mkdir(mode=0o700,parents=True,exist_ok=False)
    config = {'target':target,'token':uuid.uuid4().hex,'size':artifact['size'],'sha256':runtime_sha256,'mode':mode}
    deck_run.save(out/'inputs.json',{'config':config,'runtime':artifact,
        'sources':{str(path):run_manifest.digest(path) for path in (HERE/'pi_data.py',HERE/'pi_data_remote.py',TOOLS/'pi_runtime.py')}})
    command = list(ssh_argv)+[shlex.join(['sudo','-n','python3','-c',program(),json.dumps(config,separators=(',',':'))])]
    producer = None
    with (out/'install.stderr').open('wb') as errors,(out/'install.stdout').open('wb') as output:
        try:
            if run_manifest.remote(runtime_source):
                producer = subprocess.Popen(run_manifest.fetch_command(runtime_source),stdout=subprocess.PIPE,stderr=errors)
                stream = producer.stdout
            else: stream = Path(runtime_source).open('rb')
            try: result = subprocess.run(command,stdin=stream,stdout=output,stderr=errors,timeout=600)
            finally: stream.close()
            if result.returncode == 255: raise deck_run.RemoteUncertain('Pi data install SSH disconnected; retain custody')
            if producer and producer.wait(timeout=15): raise RuntimeError('Pi runtime producer failed; retain custody')
            if result.returncode: raise RuntimeError('Pi data install failed; inspect retained output and keep custody')
        finally:
            if producer and producer.poll() is None: producer.kill(); producer.wait()
    receipt = json.loads((out/'install.stdout').read_text())
    if not receipt.get('installed' if mode=='install' else 'verified') or not receipt.get('protected_unchanged') or not receipt.get('unmounted'):
        raise RuntimeError('Pi data transaction did not prove preservation/unmount')
    deck_run.save(out/'receipt.json',receipt)
    return receipt


def install(target,ticket,out,ssh_argv,runtime_source,runtime_sha256):
    return operate(target,ticket,out,ssh_argv,runtime_source,runtime_sha256,'install')


def verify(target,ticket,out,ssh_argv,runtime_source,runtime_sha256,installed_receipt):
    if not isinstance(installed_receipt,dict): installed_receipt=json.loads(Path(installed_receipt).read_text())
    if (not installed_receipt.get('installed') or installed_receipt.get('target')!=target or
        installed_receipt.get('runtime',{}).get('sha256')!=runtime_sha256):
        raise ValueError('data receipt does not identify this installed immutable runtime')
    return operate(target,ticket,out,ssh_argv,runtime_source,runtime_sha256,'verify')
