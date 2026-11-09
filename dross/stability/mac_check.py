"""The indite-check profile: an image whose root is Indite's Oscar disk, judged by its network log.

On top of mac_run's finite EFI boot it can put the run's files in /dross-run on the Oscar disk (a second artifact,
a flat tar) and removes them afterwards, checking the disk with e2fsck -fn. A receiver on another host keeps the
image's network log (ethd --netlog-to), which decides the run: a DROSS_SOURCE_SHA=<source> line, every required
marker and no failure marker. Steps run while the image is up, each once its marker appears in the log: a command
over native SSH or one on this host, with its output kept, and with `expect` the text that output must contain.
The manifest's options say all of this:

  {"netlog": {"host": "solid.tdf.sh", "bind": "100.121.199.1", "port": 6666},
   "required": ["all checks passed", "vfs: / unmounted"],
   "failures": [": panic", "kernel fault", "checks FAILED"],
   "native_ssh": {"port": 22, "identity": "~/.ssh/id_ed25519", "known_hosts": "~/.config/dross/indite-oscar/known_hosts"},
   "during": [{"name": "memory", "after": "gpud serving 0000:06:00.0", "wait": 120, "native": "free -m"},
              {"name": "chat", "after": "gpud serving 0000:06:00.0", "wait": 150, "host": ["curl", "..."], "expect": "output_text"}]}
"""
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess
import tarfile
import time
import mac_run

DEFAULT_FAILURES = [': panic', 'kernel fault', 'checks FAILED']


def disk_files(path):
    """What mac_remote.disk_stage must find on the disk: name, size and SHA-256 of each file in the flat tar."""
    files = {}
    with tarfile.open(path, mode='r:') as tar:
        for member in tar:
            name = member.name.removeprefix('./')
            if member.isdir() and name in ('', '.'): continue
            if not member.isfile() or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]*', name) or name == '.owner':
                raise ValueError('disk files must be regular files at the top level: '+member.name)
            files[name] = {'bytes': member.size, 'sha256': hashlib.sha256(tar.extractfile(member).read()).hexdigest()}
    return files


def files_digest(files):
    return hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()


def receiver_program(bind, port, seconds):
    return f'''import os,socket,time
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,4<<20)
s.bind(({bind!r},{int(port)}));s.settimeout(1)
print('receiver pid='+str(os.getpid()),flush=True)
end=time.monotonic()+{int(seconds)}
while time.monotonic()<end:
 try:data,peer=s.recvfrom(65536)
 except socket.timeout:continue
 for line in data.decode(errors='replace').splitlines():print(f'{{time.time():.3f}} {{peer[0]}} {{line}}',flush=True)
'''


def judge(text, source, options):
    """The run's verdict from its network log."""
    sources = re.findall(r'DROSS_SOURCE_SHA=([0-9a-f]{40})', text)
    failures = [m for m in options.get('failures', DEFAULT_FAILURES) if m in text]
    failures += ['missing: '+m for m in options.get('required', []) if m not in text]
    return {'native_seen': bool(sources), 'native_source': sources[0] if sources else None,
            'source_matches': bool(sources) and set(sources) == {source}, 'native_failures': failures}


class CheckBackend(mac_run.Backend):
    def __init__(self, out, target, ticket, manifest):
        if target != 'indite': raise ValueError('indite-check runs on Indite')
        super().__init__(out, target, ticket)
        self.options = manifest.get('options') or {}
        self.disk = manifest['artifacts'][1] if len(manifest['artifacts']) > 1 else None
        self.disk_staged = False
        self.receiver = None
        ssh = self.options.get('native_ssh')
        if ssh:
            self.native = ['ssh', '-T', '-F', '/dev/null', '-oIdentityAgent=none', '-oIdentitiesOnly=yes',
                           '-oStrictHostKeyChecking=yes', '-oBatchMode=yes', '-oConnectTimeout=5',
                           '-oUserKnownHostsFile='+str(Path(ssh['known_hosts']).expanduser()),
                           '-i', str(Path(ssh['identity']).expanduser()), '-p', str(ssh.get('port', 22)), 'root@192.168.0.66']

    def action(self, action, config, image=None):
        if action == 'stage' and self.disk:
            local = self.out/'disk.tar'
            if not local.exists():
                fetch(self.disk['path'], local)
            if hashlib.sha256(local.read_bytes()).hexdigest() != self.disk['sha256']: raise ValueError('disk archive differs from the manifest')
            files = disk_files(local)
            (self.out/'disk-files.json').write_text(json.dumps(files, indent=2)+'\n')
            # From here a cleanup has something to remove, even if staging stops halfway.
            self.disk_staged = True
            receipt = super().action('disk-stage', {**config, 'disk_sha256': files_digest(files)}, local)
            if receipt.get('disk_files') != files: raise RuntimeError('staged disk files differ')
        result = super().action(action, config, image)
        if action == 'restore' and self.disk_staged:
            disk = super().action('disk-restore', config)
            if not disk.get('disk_restored') or disk.get('e2fsck_exit') != 0: raise RuntimeError('Oscar disk not restored')
            result = {**result, 'disk': disk}
        return result

    def reboot(self):
        netlog = self.options.get('netlog')
        if netlog:
            self.log = (self.out/'netlog.txt').open('w')
            program = receiver_program(netlog['bind'], netlog['port'], 3*3600)
            self.receiver = subprocess.Popen(['ssh', '-oBatchMode=yes', '-oConnectTimeout=5', netlog['host'], 'nice -n 19 python3 -u -'],
                                             stdin=subprocess.PIPE, stdout=self.log, stderr=subprocess.STDOUT)
            self.receiver.stdin.write(program.encode()); self.receiver.stdin.close()
            deadline = time.monotonic()+15
            while not re.search(r'receiver pid=\d+', self.netlog()):
                if self.receiver.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('network log receiver did not start: '+self.netlog()[-500:])
                time.sleep(.1)
        return super().reboot()

    def netlog(self):
        path = self.out/'netlog.txt'
        return path.read_text(errors='replace') if path.exists() else ''

    def stop_receiver(self):
        if not self.receiver: return
        match = re.search(r'receiver pid=(\d+)', self.netlog())
        if match: subprocess.run(['ssh', '-oBatchMode=yes', '-oConnectTimeout=5', self.options['netlog']['host'], 'kill '+match[1]], timeout=30)
        try: self.receiver.wait(timeout=15)
        except subprocess.TimeoutExpired: self.receiver.kill(); self.receiver.wait()
        self.log.close(); self.receiver = None

    def step(self, step):
        if 'native' in step: command = self.native+[step['native']]
        else: command = list(step['host'])
        try:
            r = subprocess.run(command, capture_output=True, timeout=step.get('timeout', 120))
            output, code = r.stdout+r.stderr, r.returncode
        except subprocess.TimeoutExpired as e:
            output, code = (e.stdout or b'')+(e.stderr or b''), 'timeout'
        (self.out/('during-'+step['name']+'.txt')).write_bytes(output)
        result = {'name': step['name'], 'exit': code}
        if 'expect' in step: result['expected_seen'] = step['expect'].encode() in output
        return result

    def observe(self, old, source, seconds, interrupted):
        deadline = time.monotonic()+seconds; seen = {}; done = []; old_live = False; returned = None
        steps = self.options.get('during', [])
        host_command = shlex.join(['sh', '-c', 'hostname; cat /proc/sys/kernel/random/boot_id'])
        try:
            while time.monotonic() < deadline and returned is None:
                text = self.netlog()
                for i, step in enumerate(steps):
                    if i not in seen and step['after'] in text: seen[i] = time.monotonic()
                    if i in seen and i not in {d['index'] for d in done} and time.monotonic() >= seen[i]+step.get('wait', 0) and not interrupted():
                        done.append({'index': i, **self.step(step)})
                try:
                    r = subprocess.run(self.host+[host_command], capture_output=True, text=True, timeout=8); lines = r.stdout.splitlines()
                    if r.returncode == 0 and len(lines) == 2 and lines[0] == self.target and re.fullmatch('[0-9a-f-]{36}', lines[1]):
                        if lines[1] != old: returned = lines[1]
                        old_live = lines[1] == old
                    else: old_live = False
                except subprocess.TimeoutExpired: old_live = False
                time.sleep(2)
        finally:
            self.stop_receiver()
        verdict = judge(self.netlog(), source, self.options)
        verdict['native_failures'] += ['step not run: '+s['name'] for i, s in enumerate(steps) if i not in {d['index'] for d in done}]
        verdict['native_failures'] += [f"step failed: {d['name']} (exit {d['exit']})" for d in done if d['exit'] != 0]
        verdict['native_failures'] += ['step output lacks its expected text: '+d['name'] for d in done if d.get('expected_seen') is False]
        result = {'returned': returned is not None, 'old_linux_responsive': old_live, 'during': done, **verdict}
        if returned: result['boot_id'] = returned
        return result


def fetch(source, dest):
    """A retained artifact, on this host or Voyage's /storage, copied for staging."""
    if str(source).startswith('voyage.tdf.sh:'):
        with dest.open('xb') as stream:
            subprocess.run(['ssh', '-oBatchMode=yes', '-oConnectTimeout=5', 'voyage.tdf.sh', 'cat -- '+shlex.quote(str(source).split(':', 1)[1])],
                           stdout=stream, check=True, timeout=600)
    else: dest.write_bytes(Path(source).read_bytes())
