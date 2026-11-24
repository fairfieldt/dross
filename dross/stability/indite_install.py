#!/usr/bin/env python3
"""Install/select Indite's persistent desktop inside an existing controller lease.

These operations neither reboot nor end the lease. The normal desktop controller
owns the boot, native session, Linux return, and release.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import threading
import uuid
import zlib
from deck_run import RemoteUncertain

import controller_identity
import run_manifest

HERE = Path(__file__).resolve().parent
MODULES = 'part_gpt ext2 fat search search_fs_uuid chain loadenv terminal sleep halt test reboot normal echo'


def loader_config(root_uuid, token, selector):
    if not re.fullmatch('[0-9a-f-]{36}', root_uuid) or not re.fullmatch('[0-9a-f]{32}', token):
        raise ValueError('invalid loader identity')
    if not re.fullmatch(r'[A-Za-z0-9_.>+:-]+', selector): raise ValueError('invalid Linux selector')
    image = '/var/lib/dross/indite/releases/'+token+'/DROSS.EFI'
    return f'''set dross_root=
search --no-floppy --fs-uuid --set=dross_root {root_uuid}
if [ -n "$dross_root" ]; then
    set next_entry='{selector}'
    if save_env -f ($dross_root)/boot/grub/grubenv next_entry; then
        set next_entry=
        load_env -f ($dross_root)/boot/grub/grubenv next_entry
        if [ "$next_entry" = '{selector}' ]; then
            if chainloader ($dross_root){image}; then
                boot
            fi
            echo "Dross could not start. Returning to Linux."
            sleep 3
            reboot
        fi
    fi
fi
echo "Dross could not select Linux for the next boot."
halt
'''


def leased(ticket, cleanup=False):
    if os.environ.get('GPUQ_TICKET') != str(ticket):
        raise RuntimeError('requires the existing Indite controller gpuq run lease')
    identity = controller_identity.inspect('indite')
    reply = subprocess.run(['gpuq','--on','indite','--json','status',str(ticket)],
                           capture_output=True, text=True, check=True, timeout=30)
    own = json.loads(reply.stdout).get('you') or {}
    if own.get('id') != ticket or own.get('state') != 'running' or (own.get('yield_requested') and not cleanup):
        raise RuntimeError('Indite lease is not running or a yield is requested')
    return identity


def program():
    # Reuse the exact same host/GRUB proof as the canonical Mac test runner.
    payloads = [(name, base64.b64encode((HERE/name).read_bytes()).decode()) for name in
                ('mac_grub.py', 'mac_remote.py', 'indite_install_remote.py')]
    return ("import base64,sys,zlib;g={'__name__':'indite_install_helpers'};"+
            ';'.join(f"exec(compile(base64.b64decode({data!r}),{name!r},'exec'),g)" for name,data in payloads)+
            ";sys.argv[2]=zlib.decompress(base64.b64decode(sys.argv[2])).decode();g['main']()")


class Remote:
    def __init__(self, out):
        self.out = Path(out)
        self.host = ['ssh','-T','-oBatchMode=yes','-oStrictHostKeyChecking=yes',
                     '-oConnectTimeout=5','indite.tdf.sh']

    def action(self, action, config, loader=None, image=None):
        packed = base64.b64encode(zlib.compress(json.dumps(config,separators=(',',':')).encode())).decode()
        command = self.host+[shlex.join(['sudo','-n','python3','-c',program(),action,
                                        packed])]
        producer = [None]; send_errors = []
        with (self.out/(action+'.stderr')).open('ab') as errors, (self.out/(action+'.stdout')).open('wb') as output:
            process = subprocess.Popen(command, stdin=subprocess.PIPE if loader else subprocess.DEVNULL,
                                       stdout=output, stderr=errors)
            def send():
                try:
                    with Path(loader).open('rb') as stream:
                        while part := stream.read(4 << 20): process.stdin.write(part)
                    if run_manifest.remote(image):
                        producer[0] = subprocess.Popen(run_manifest.fetch_command(image), stdout=subprocess.PIPE, stderr=errors)
                        stream = producer[0].stdout
                    else: stream = Path(image).open('rb')
                    try:
                        while part := stream.read(4 << 20): process.stdin.write(part)
                    finally: stream.close()
                    if producer[0] and producer[0].wait(timeout=15): raise RuntimeError('artifact producer failed')
                except BaseException as error: send_errors.append(error)
                finally:
                    try: process.stdin.close()
                    except BrokenPipeError: pass
            sender = threading.Thread(target=send, daemon=True) if loader else None
            try:
                if sender: sender.start()
                code = process.wait(timeout=240)
                if code == 255: raise RemoteUncertain(action+' SSH disconnected; retain custody for inspection')
                if code: raise RuntimeError(action+' failed; inspect '+str(self.out/(action+'.stderr')))
                if sender:
                    sender.join(timeout=20)
                    if sender.is_alive(): raise RuntimeError('artifact sender did not finish')
                    if send_errors: raise RuntimeError('artifact sender failed') from send_errors[0]
            finally:
                if process.poll() is None: process.kill(); process.wait()
                if producer[0] and producer[0].poll() is None: producer[0].kill(); producer[0].wait()
                if sender: sender.join(timeout=5)
        return json.loads((self.out/(action+'.stdout')).read_text())


def build_loader(builder, config, out, loader_root='/storage/claude-work'):
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9.-]*', builder): raise ValueError('invalid builder host')
    cfg = loader_config(config['before']['root_uuid'], config['token'], config['before']['linux_entry']['selector'])
    (out/'grub.cfg').write_text(cfg)
    if not re.fullmatch(r'/[A-Za-z0-9_./-]+', loader_root) or '..' in loader_root.split('/'): raise ValueError('invalid loader root')
    destination = loader_root+'/indite-persistent-loader-'+config['token']+'/results'
    script = '''import hashlib,json,subprocess,sys
from pathlib import Path
p=Path(sys.argv[1]);p.mkdir(parents=True,exist_ok=False)
(p/'grub.cfg').write_bytes(sys.stdin.buffer.read(16384))
command=['grub-mkstandalone','-O','x86_64-efi','--locales=','--fonts=',
         '--install-modules='+sys.argv[2],'--modules='+sys.argv[2],
         '-o',str(p/'BOOTX64.EFI'),'boot/grub/grub.cfg='+str(p/'grub.cfg')]
(p/'command.json').write_text(json.dumps(command,indent=2))
with (p/'build.log').open('wb') as log:subprocess.run(command,check=True,stdout=log,stderr=subprocess.STDOUT,timeout=60)
image=p/'BOOTX64.EFI'
print(json.dumps({'path':str(image),'size':image.stat().st_size,'sha256':hashlib.file_digest(image.open('rb'),'sha256').hexdigest()}))
'''
    build = shlex.join(['python3','-c',script,destination,MODULES])
    shell = ('. "$HOME/claude-work/dross-tools/env.sh"\n'
             'export PATH="$HOME/claude-work/dross-tools/gbin:$PATH"\nexec '+build)
    command = run_manifest.ssh(builder)+[shlex.join(['bash','-c',shell])]
    result = subprocess.run(command, input=cfg.encode(), capture_output=True, check=True, timeout=90)
    (out/'loader-build.stderr').write_bytes(result.stderr)
    built = json.loads(result.stdout); (out/'loader-build.json').write_text(json.dumps(built,indent=2)+'\n')
    loader = out/'BOOTX64.EFI'
    with loader.open('xb') as stream:
        subprocess.run(run_manifest.fetch_command(builder+':'+built['path']), stdout=stream, check=True, timeout=30)
    if loader.stat().st_size != built['size'] or run_manifest.digest(loader) != built['sha256']:
        raise ValueError('built loader changed')
    return loader, built


def output(path):
    path = Path(path).resolve()
    if 'target' in path.parts: raise ValueError('results must be retained outside target')
    path.mkdir(mode=0o700, parents=True, exist_ok=False)
    (path/'controller-source.json').write_text(json.dumps({name:run_manifest.digest(HERE/name) for name in
        ('indite_install.py','indite_install_remote.py','mac_remote.py','mac_grub.py')},indent=2)+'\n')
    return path


def install(image, source, sha256, out, ticket, builder='voyage.tdf.sh', loader_root='/storage/claude-work'):
    if not re.fullmatch('[0-9a-f]{40}', source) or not re.fullmatch('[0-9a-f]{64}', sha256):
        raise ValueError('full source commit and SHA-256 are required')
    artifact = run_manifest.artifact_info(image)
    if artifact['sha256'] != sha256 or not 1 << 20 <= artifact['size'] <= 2 << 30:
        raise ValueError('artifact hash/size mismatch')
    out = output(out); identity = leased(ticket)
    (out/'controller.json').write_text(json.dumps({'ticket':ticket,'identity':identity},indent=2)+'\n')
    config = {'token':uuid.uuid4().hex,'source':source,'sha256':sha256,'size':artifact['size']}
    remote = Remote(out); config['before'] = remote.action('baseline', config)
    (out/'baseline.json').write_text(json.dumps(config['before'],indent=2)+'\n')
    loader, built = build_loader(builder, config, out, loader_root)
    config.update(loader_size=built['size'], loader_sha256=built['sha256'])
    (out/'inputs.json').write_text(json.dumps({**config,'artifact':artifact},indent=2)+'\n')
    leased(ticket)
    receipt = remote.action('install', config, loader, artifact['path'])
    (out/'receipt.json').write_text(json.dumps(receipt,indent=2)+'\n')
    return receipt


def select(receipt, out, ticket):
    if not isinstance(receipt, dict): receipt = json.loads(Path(receipt).read_text())
    leased(ticket); out = output(out)
    result = Remote(out).action('select', {'token':receipt['token'],'receipt':receipt})
    (out/'selected.json').write_text(json.dumps(result,indent=2)+'\n')
    return result


def rollback(receipt, out, ticket):
    if not isinstance(receipt, dict): receipt = json.loads(Path(receipt).read_text())
    leased(ticket, cleanup=True); out = output(out)
    result = Remote(out).action('rollback', {'token':receipt['token'],'receipt':receipt})
    (out/'rollback.json').write_text(json.dumps(result,indent=2)+'\n')
    return result


def unselect(receipt, selection, out, ticket):
    if not isinstance(receipt, dict): receipt = json.loads(Path(receipt).read_text())
    if not isinstance(selection, dict): selection = json.loads(Path(selection).read_text())
    leased(ticket, cleanup=True); out = output(out)
    result = Remote(out).action('unselect', {'token':receipt['token'],'receipt':receipt,'selection':selection})
    (out/'unselected.json').write_text(json.dumps(result,indent=2)+'\n')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='action', required=True)
    command = commands.add_parser('install')
    command.add_argument('--image', required=True); command.add_argument('--source', required=True)
    command.add_argument('--sha256', required=True); command.add_argument('--builder', default='voyage.tdf.sh')
    for name in ('select','unselect','rollback'):
        command = commands.add_parser(name); command.add_argument('--receipt', type=Path, required=True)
        if name == 'unselect': command.add_argument('--selection', type=Path, required=True)
    for command in commands.choices.values():
        command.add_argument('--out', type=Path, required=True); command.add_argument('--ticket', type=int, required=True)
    args = vars(parser.parse_args()); action = args.pop('action')
    result = {'install':install,'select':select,'unselect':unselect,'rollback':rollback}[action](**args)
    print(json.dumps(result,indent=2))


if __name__ == '__main__': main()
