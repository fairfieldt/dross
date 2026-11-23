#!/usr/bin/env python3
"""Run file recognition through the phone launcher and Browser in an isolated AArch64 Oscar VM.

No phone commands, microphones, USB passthrough, network uplink, host shares or real user disk.
Inputs: phone shell image, the built AArch64 wake fixtures, browser binary, and a fresh output dir.
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT/'rv64'), str(ROOT/'phone'), str(ROOT/'desktop/tools')]
import pack, module, abl_sim, desktop_graph


def install_fixtures(fixture, home, rate):
    for name in ('wake-replay','browser.kws','oscar.dict','negated.pcm','browser-samantha.pcm','en-us'):
        if name == 'en-us': shutil.copytree(fixture/name, home/name)
        else: shutil.copy(fixture/name, home/name)
    fmt = ' --pcm-48k' if rate == 48000 else ''
    for name in ('negated.pcm', 'browser-samantha.pcm'):
        if rate == 48000:
            subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-y', '-f', 's16le',
                            '-ar', '16000', '-ac', '1', '-i', fixture/name, '-ar', '48000',
                            '-f', 's16le', home/name], check=True)
    (home/'check.sh').write_text(f'''set -e
cd /disk/home
s=0; ./wake-replay --open-browser{fmt} <negated.pcm || s=$?
test "$s" = 3
echo VOICE_NEGATIVE_REJECTED
echo VOICE_POSITIVE_BEGIN
./wake-replay --open-browser{fmt} <browser-samantha.pcm
echo VOICE_ACK_RETURNED
''')

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--fixtures', type=Path, help='synthetic bundle, omit if the image carries its own check')
    for name in ('image', 'browser', 'out'):
        p.add_argument('--'+name, type=Path, required=True)
    p.add_argument('--rate', type=int, choices=(16000, 48000), required=True,
                   help='ASM mono rate to exercise with file-only synthetic speech')
    a = p.parse_args()
    out = a.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    work = ROOT.parent / 'target/voice-vm'
    native = work/'aarch64-unknown-none/release'
    for crate, manifest in [('virtiod', ROOT/'Cargo.toml'), ('oscar-native-supervisor', ROOT/'desktop/Cargo.toml')]:
        subprocess.run(['cargo','build','--locked','--release','--target-dir',work,'--manifest-path',manifest,
                        '--target','aarch64-unknown-none','--config','profile.release.debug=0',
                        '-p',crate,'--features','native','--bin',crate], check=True, cwd=ROOT)
    phone = abl_sim.load(a.image.read_bytes(), 8)
    (out/'kernel.Image').write_bytes(phone.image)
    mods = pack.unpack(phone.ramdisk)
    lines = mods['init.conf'].decode().splitlines()
    embedded = 'check /bin/busybox 0 sh /voice-check/check.sh' in lines
    if embedded and (a.fixtures or a.rate != 16000) or not embedded and not a.fixtures:
        p.error('use the embedded 16 kHz check as-is, or supply fixtures for a plain image')
    check = 'check /bin/busybox 0 sh ' + ('/voice-check/check.sh' if embedded else '/disk/home/check.sh')
    def line(prefix):
        found = [s for s in lines if s.startswith(prefix)]
        if len(found) != 1: raise ValueError(f'expected one {prefix}')
        return found[0]
    vm = desktop_graph.init_conf('aarch64', source_sha='0'*40, features={'browser'}, inputs={'browser'}, tailscale=False)
    def virt(prefix): return next(s for s in vm.splitlines() if s.startswith(prefix))
    conf = ['channel '+n for n in 'launch fsadmin services fsready netadmin netready tray trayview settings settingsadmin settingsview resourcesadmin disk seat ethernet'.split()]
    conf += ['mount root /disk', 'netservice netservice',
             ' '.join(w for w in line('broker ').split() if not any(n in w for n in ('poweradmin','locadmin','diskadmin','diskview','modemstorage','bootslotview','vibadmin','unix-storage','rules/storage','rules/modem-storage','rules/boot-slots'))),
             virt('native virtiod '), virt('service fsd ').replace(' %writable=1',''),
             virt('native unix-netd '), 'require fsready 60000 7265616479', line('service oscar-resourced '),
             line('service oscar-settingsd '), virt('native oscar-session '), line('service oscar-launcher '),
             line('service oscar-tray '), 'sleep 1000', 'check-timeout 60000',
             check,'sleep 7000','reboot']
    mods['init.conf'] = ('\n'.join(conf)+'\n').encode()
    mods['virtiod'] = module.compact((native/'virtiod').read_bytes())
    mods['entropy.seed'] = os.urandom(32)
    (out/'vm.bundle').write_bytes(pack.encode(mods.items()))
    # New filesystem, never a copy of anyone's disk. Disk binaries, not built-in app modules.
    tree = out/'tree'; app = tree/'oscar/bin/3'; app.mkdir(parents=True)
    shutil.copyfile(a.browser, app/'oscar-browser-window')
    shutil.copyfile(native/'oscar-native-supervisor', app/'oscar-native-supervisor')
    home = tree/'home'; home.mkdir()
    if not embedded:
        install_fixtures(a.fixtures.resolve(), home, a.rate)
    subprocess.run([sys.executable, ROOT/'linux/mkroot.py',out/'data.img','256',tree],check=True)
    cmd = ['qemu-system-aarch64','-nodefaults','-no-reboot','-machine','virt,gic-version=3',
           '-accel','hvf' if sys.platform == 'darwin' else 'kvm','-cpu','host','-m','4G','-smp','4',
           '-global','virtio-mmio.force-legacy=false','-kernel',out/'kernel.Image','-initrd',out/'vm.bundle',
           '-drive',f'if=none,id=disk,format=raw,readonly=on,file={out}/data.img','-device','virtio-blk-device,drive=disk',
           '-device','virtio-gpu-device','-device','virtio-keyboard-device','-device','virtio-mouse-device',
           '-netdev','user,id=isolated,restrict=on','-device','virtio-net-device,netdev=isolated',
           '-audiodev','none,id=audio','-display','none','-serial',f'file:{out}/serial.log']
    subprocess.run(cmd, check=True, timeout=120)
    records = (out/'serial.log').read_text(errors='replace').splitlines()
    def position(prefix):
        return next((i for i, r in enumerate(records) if r.startswith(prefix)), -1)
    neg = position('unixd: busybox: VOICE_NEGATIVE_REJECTED')
    pos = position('unixd: busybox: VOICE_POSITIVE_BEGIN')
    launch = position('oscar-launcher: launcher: open browser from a shell')
    ack = position('unixd: busybox: browser launch acknowledged')
    frame = next((i for i, r in enumerate(records) if re.fullmatch(
        r'oscar-browser-window: browser: presented frames=[1-9][0-9]*', r)), -1)
    if not (0 <= neg < pos < launch < ack and launch < frame
            and records.count('unixd: busybox: VOICE_ACK_RETURNED') == 1
            and 'init: all checks passed' in records and 'aarch64: shutdown (success)' in records):
        sys.exit('No verified VM launch; see serial.log')
    print('VM: negative rejected, positive acknowledged, browser presented a frame')

if __name__=='__main__': main()
