#!/usr/bin/env python3
"""Run native Quake with the existing hosted Mesa backend in an isolated KVM VM."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tarfile
import time
from elf import check
from evidence import snapshot
HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
p = argparse.ArgumentParser()
p.add_argument('--out', type=Path, required=True)
p.add_argument('--data', type=Path, required=True, help='Private directory containing id1/pak0.pak')
p.add_argument('--game', type=Path, default=HERE/'target/build/x86_64-unknown-dross/release/oscar-quake-wgpu')
p.add_argument('--service', type=Path, default=DROSS/'desktop/wgpu-remote/target/x86_64-unknown-linux-musl/release/oscar-wgpu-service')
p.add_argument('--frames', type=int, default=60)
p.add_argument('--seconds', type=int, default=240)
a = p.parse_args()
a.game = a.game.resolve(); a.service = a.service.resolve(); a.data = a.data.resolve()
a.out = a.out.resolve(); a.out.mkdir(parents=True, exist_ok=True)
if not os.access('/dev/kvm', os.W_OK): raise SystemExit('Use an x86_64 KVM host for this software Mesa runtime test')
if a.frames < 4: raise SystemExit('Use at least four frames to check changing world content')
vm = HERE/'target/quake-vm'; vm.mkdir(parents=True, exist_ok=True)
def run(command, name, cwd=DROSS):
    with (a.out/f'{name}.log').open('w') as log:
        subprocess.run(list(map(str,command)), cwd=cwd, stdout=log, stderr=subprocess.STDOUT, check=True)
check(a.game, 'x86_64')
run(['cargo','build','--locked','--release','--manifest-path',DROSS/'desktop/Cargo.toml','--target','x86_64-unknown-none','-p','oscar-desktop-native','--features','native','--bin','oscar-windowd','--bin','oscar-session','--target-dir',vm/'cargo'],'build-window')
run(['cargo','build','--locked','--release','-p','fsd','--target','x86_64-unknown-none','--target-dir',vm/'cargo'],'build-files')
root = vm/'root'; (root/'quake/id1').mkdir(parents=True,exist_ok=True)
shutil.copy2(a.data/'id1/pak0.pak', root/'quake/id1/pak0.pak')
disk = a.out/'disk.img'
run(['python3',DROSS/'linux/mkroot.py',disk,'1024',DROSS/'target/selfhost/alpine-minirootfs-3.24.3-x86_64.tar.gz',HERE/'target/fixture-packages.tar',root],'make-root')
conf = a.out/'init.conf'
# Mesa's CPU adapter is selected explicitly by the service; no physical GPU or NIC.
conf.write_text(f'''check-timeout {a.seconds*1000}
channel seat
channel game
channel disk
channel rootup
channel files
channel graphics
native usbd @disk=block @seat=seat %width=$display-width %height=$display-height
native fsd @disk=block @rootfs=service @rootup=ready @files=files %writable=1 %files-root=/quake %epoch=$boot-epoch
root rootfs rootup 60000
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @game=client/quake %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
start oscar-wgpu-service @graphics=graphics %software=1
native-check oscar-quake-wgpu 0 @graphics=graphics @files=files @game=window %program=oscar-quake-wgpu %quake=/ %demo=demo1 %gpu-backend=vulkan %arg=--frames %arg={a.frames} %arg=--output %arg=/frame.ppm
sleep 1000
reboot
''')
with tarfile.open(vm/'empty.tar','w'): pass
native = vm/'cargo/x86_64-unknown-none/release'
modules = [(name,native/name) for name in ['oscar-session','oscar-windowd','fsd']]
modules += [('oscar-quake-wgpu',a.game),('oscar-wgpu-service',a.service)]
run(['python3',DROSS/'stage-image.py','--out',vm,'--init-conf',conf,'--rootfs',vm/'empty.tar','--features','unix','--omit-module','selftest',*[f'--module={name}={file}' for name,file in modules]],'stage')
spec = importlib.util.spec_from_file_location('quake_ui_qemu',DROSS/'desktop/ui-native/test-qemu.py')
ui = importlib.util.module_from_spec(spec);spec.loader.exec_module(ui)
os.environ['TIMEOUT'] = str(a.seconds)
record = snapshot(DROSS,a.out,a.game,[],paths=['.'])
# A supplied executable can have been built from an earlier source snapshot.
# Keep its build record/source separate from the harness tree used to launch it.
record['harness_source'] = record.pop('source')
record['harness_source_files'] = record.pop('source_files')
record['harness_source_snapshot_sha256'] = record.pop('source_snapshot_sha256')
build_record = a.game.parent.parent/'run.json' if a.game.parent.name == 'built' else None
if build_record is not None and build_record.exists():
    built = json.loads(build_record.read_text())
    image = built.get('native_images', {}).get('oscar-quake-wgpu', {})
    if not built.get('passed') or image.get('sha256') != record['executable_sha256']:
        raise SystemExit('The supplied game does not match a passing native build record')
    shutil.copy2(build_record,a.out/'game-build.json')
    record['game_build_source'] = built['source']
    frozen = build_record.parent/'source.tar.gz'
    if frozen.exists():
        digest = hashlib.sha256(frozen.read_bytes()).hexdigest()
        if built.get('source_snapshot_sha256') != digest:
            raise SystemExit('The game source snapshot does not match its build record')
        shutil.copy2(frozen,a.out/'game-source.tar.gz')
        record['game_source_snapshot_sha256'] = digest
    else:
        subprocess.run(['git','archive','--format=tar.gz',f'--output={a.out}/game-source.tar.gz',built['source'],'--','dross'],cwd=DROSS.parent,check=True)
record.update(native_elf=check(a.game,'x86_64'),service_sha256=hashlib.sha256(a.service.read_bytes()).hexdigest(),pak0_sha256=hashlib.sha256((a.data/'id1/pak0.pak').read_bytes()).hexdigest(),frames=a.frames)
# Validate and freeze the supplied build before starting a process we must reap.
machine = ui.NetworkedMachine(vm,['-net','none','-drive',f'if=none,id=stick,format=raw,cache=none,file={disk}','-device','usb-storage,bus=xhci.0,drive=stick'],memory='4G')
record['command'] = machine.qemu.args
log = lambda: machine.log.read_text(errors='replace')
try:
    with socket.socket(socket.AF_UNIX) as monitor:
        monitor_deadline = min(machine.end,time.monotonic()+10)
        while True:
            try:
                monitor.connect(str(machine.monitor))
                break
            except (FileNotFoundError,ConnectionRefusedError):
                if machine.qemu.poll() is not None or time.monotonic() >= monitor_deadline:
                    raise RuntimeError('QEMU monitor did not become ready')
                time.sleep(0.01)
        saved = False
        while machine.qemu.poll() is None:
            text = log()
            if not saved and 'frame 30:' in text:
                monitor.sendall(f'screendump {a.out}/window.ppm\n'.encode());saved = True
            if time.monotonic() >= machine.end: raise RuntimeError('Native Quake timed out')
            time.sleep(0.1)
    record['returncode'] = machine.qemu.returncode
finally:
    if machine.qemu.poll() is None: machine.qemu.kill();machine.qemu.wait()
    shutil.copy2(machine.log,a.out/'serial.log')
    (a.out/'run.json').write_text(json.dumps(record,indent=2)+'\n')
serial = log()
passed = record['returncode'] == 33 and f'ok: Quake {a.frames} frames' in serial and 'init: all checks passed' in serial and 'graphics-service: adapter=' in serial and 'device_type: Cpu' in serial
recovered = subprocess.run(['/usr/sbin/e2fsck','-fy',str(disk)],capture_output=True,text=True)
(a.out/'fsck-recovery.log').write_text(recovered.stdout+recovered.stderr)
verified = subprocess.run(['/usr/sbin/e2fsck','-fn',str(disk)],capture_output=True,text=True)
(a.out/'fsck-verified.log').write_text(verified.stdout+verified.stderr)
passed &= verified.returncode == 0
if passed:
    run(['/usr/sbin/debugfs','-R',f'dump /quake/frame.ppm {a.out}/frame.ppm',disk],'dump-frame')
    from PIL import Image
    Image.open(a.out/'frame.ppm').save(a.out/'frame.png')
    if (a.out/'window.ppm').exists(): Image.open(a.out/'window.ppm').save(a.out/'window.png')
record['passed'] = bool(passed)
(a.out/'run.json').write_text(json.dumps(record,indent=2)+'\n')
print(serial[-7000:])
raise SystemExit(0 if passed else 1)
