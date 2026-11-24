#!/usr/bin/env python3
"""Build a J413 audio boot (--mode codec or transport): kernel.Image, desktop.bundle, init.conf.

The kernel raises the shared amplifier shutdown line (AP88) for one bounded
window; apple-audio reads the four codec IDs inside it and then watches the
kernel cut the line at its deadline. No NCO, MCA, ADMAC or DMA is started.
No hardware access: run the result with capture-network.py under a lease.
"""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys

import boot_profiles
from boot_profiles import Profile

ROOT = Path(__file__).resolve().parents[3]
DROSS = ROOT / 'dross'
sys.path.insert(0, str(DROSS / 'rv64'))
from module import compact  # noqa: E402
from pack import pack, unpack  # noqa: E402

BASE_DATA = {'rootfs.tar': '90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318'}
LOW = 'native-check apple-audio-cutoff-low-check 0 @hardware/apple-audio-cutoff-low-check=descriptor %cpu=0'
AUDIO = {
         # Codec IDs in the kernel's muted-init window: the CS42L84 headphone codec (read-only), then the amplifiers.
         'codec': ('native apple-audio @hardware/apple-audio=hardware @pmgraudio=power '
                   '@hardware/apple-audio-muted-init=cutoff @hardware/apple-audio-jack=jack %cpu=0'),
         # AP88 stays low: NCO, MCA and ADMAC run a silent buffer with every amplifier shut down.
         'transport': ('native apple-audio @hardware/apple-audio=hardware @pmgraudio=power '
                       '@!hardware/apple-audio-playback=playback %cpu=0'),
         # Muted amplifiers, sense capture and kernel lease renewal, then a planned cut.
         'lease': ('native apple-audio @hardware/apple-audio=hardware @pmgraudio=power '
                   '@hardware/apple-audio-muted-init=cutoff @!hardware/apple-audio-playback=playback %cpu=0'),
         # The lease under the Asahi thermal model, with a low-level unmuted tone.
         'model': ('native dross-speaker-model @speakermodel=feedback\n'
                   'native apple-audio @hardware/apple-audio=hardware @pmgraudio=power '
                   '@hardware/apple-audio-muted-init=cutoff @!hardware/apple-audio-playback=playback '
                   '@speakermodel=model %cpu=0'),
         # The protected lease serving a test client's stream and the volume control.
         'service': ('native dross-speaker-model @speakermodel=feedback\n'
                     'native apple-audio @hardware/apple-audio=hardware @pmgraudio=power '
                     '@hardware/apple-audio-muted-init=cutoff @!hardware/apple-audio-playback=playback '
                     '@speakermodel=model @streamtest=stream0 @audiocontrol=control %cpu=0\n'
                     'native apple-audio-stream-test @streamtest=audio @audiocontrol=control')}
PROFILES = {
    'codec': (Profile.JACK,),
    'transport': (Profile.PLAYBACK,),
    'lease': (Profile.PLAYBACK,),
    'model': (Profile.PLAYBACK,),
    'service': (Profile.PLAYBACK,),
}
ACTORS = [('init', 'init'), ('dross-unixd', 'unixd'), ('dross-serviced', 'serviced'),
          ('apple-usbd', 'apple-usbd'), ('apple-pmgr', 'apple-pmgr'), ('apple-watchdog', 'apple-watchdog'),
          ('apple-smc', 'apple-smc'), ('powerd', 'powerd')]
# RAM root and wired SSH only: no internal or external disk, display, SMC or MTP.
BASE = """channel sessiondone
channel watchdogend
channel smc
channel smcpower
channel smcready
channel smcsystem
channel powersystem
channel powerready
channel ethernet
channel netready
channel pmgraudio
channel pmgrready
netservice netservice
native apple-usbd @resource/apple-usb-1-mmio=resource/mmio @resource/apple-usb-1-irq=resource/irq @resource/apple-usb-1-dma=resource/dma @ethernet=ethernet %base=$apple-usb-1-base %irq=$apple-usb-1-irq %device=$apple-usb-1-dma %granule=$apple-usb-1-granule %width=$display-width %height=$display-height
native unix-netd @ethernet=ethernet @netservice=service @netready=ready %ip=192.168.0.206 %prefix=24 %gateway=192.168.0.1 %dns-server=192.168.0.1
require netready 30000 7265616479
check /usr/sbin/dropbearconvert 0 openssh dropbear /etc/test-hostkey /tmp/m2-hostkey
start /usr/sbin/dropbear -F -s -p 192.168.0.206:22 -r /tmp/m2-hostkey
check /usr/bin/kmsg 0 /tmp/boot.log
native apple-watchdog @resource/apple-watchdog=resource/mmio @sessiondone=done @watchdogend=ending %base=$apple-watchdog-base %hz=$apple-watchdog-hz %seconds=$apple-watchdog-seconds
native apple-smc @resource/apple-smc-mailbox=mailbox %mailbox-base=$apple-smc-mailbox-base %mailbox-size=$apple-smc-mailbox-size @resource/apple-smc-sram=sram %sram-base=$apple-smc-sram-base %sram-size=$apple-smc-sram-size @smc=gpio @smcpower=power @smcready=ready %chip=$apple-smc-chip %board=$apple-smc-board @smcsystem=restart
require smcready 5000 7265616479
native powerd @smcpower=smc @powerready=ready @smcsystem=smc-system @powersystem=system @watchdogend=watchdog @unix-power=power-menu/unix
require powerready 5000 7265616479
native apple-pmgr @hardware/apple-pmgr=hardware @pmgrready=ready @pmgraudio=audio
require pmgrready 5000 7265616479
""" + LOW + """
check /bin/busybox 0 uname -a
# The session ends at run.py --runtime; init then restarts hallow through powerd and the SMC.
require sessiondone 90000000 646f6e65
reboot powersystem
"""


def configuration(mode):
    extra = {'model': ['channel speakermodel'],
             'service': ['channel speakermodel', 'channel streamtest', 'channel audiocontrol']}
    lines = extra.get(mode, []) + BASE.splitlines()
    lines[lines.index(LOW) + 1:lines.index(LOW) + 1] = AUDIO[mode].split('\n')
    text = '\n'.join(lines) + '\n'
    for word in ('apple-pcie', 'admac', 'transport', 'mca', 'nco', 'fsd', 'disk'):
        assert word not in text.lower(), word
    assert text.count('native apple-audio ') == 1 and lines[-1] == 'reboot powersystem'
    return text


def base_data(bundle, out):
    members = unpack(Path(bundle).read_bytes())
    for name, digest in BASE_DATA.items():
        data = members[name]
        assert hashlib.sha256(data).hexdigest() == digest, name
        (out / name).write_bytes(data)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--base-bundle', type=Path, required=True,
                    help='earlier hallow bundle holding the accepted rootfs.tar and tpmtfw-j413.bin')
    ap.add_argument('--netd', type=Path, required=True, help='unix-netd from netstack3/build-netd.py')
    ap.add_argument('--work', type=Path, default=ROOT / 'target/audio-muted-init')
    ap.add_argument('--out', type=Path, required=True, help='new inputs directory under target/')
    ap.add_argument('--mode', choices=sorted(AUDIO), default='codec')
    ap.add_argument('--model', type=Path,
                    help='dross-speaker-model built per toolchain/speaker-safety (required for --mode model)')
    a = ap.parse_args()
    out = a.out.resolve()
    assert out.is_relative_to(ROOT / 'target') and not out.exists(), 'fresh --out under target/'
    work = a.work.resolve()
    modules = work / 'modules'
    modules.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, RUSTFLAGS='-C link-arg=-zmax-page-size=4096')
    common = ['cargo', 'build', '--locked', '--release', '--config', 'profile.release.debug=0',
              '--target', 'aarch64-unknown-none', '--target-dir', str(work / 'actors')]

    def run(command, **kw):
        subprocess.run([str(c) for c in command], check=True, env=kw.pop('env', env), cwd=kw.pop('cwd', DROSS), **kw)

    command = list(common)
    for package, name in ACTORS:
        command += ['-p', package, '--bin', name]
    run(command)
    run(common + ['-p', 'apple-audio', '--features', 'native,feedback-native', '--bin', 'apple-audio',
                  '--bin', 'apple-audio-stream-test'])
    run(common + ['--manifest-path', DROSS / 'user/apple-pinctrl/Cargo.toml', '--features', 'native',
                  '--bin', 'apple-pinctrl'])
    run(common + ['--manifest-path', DROSS / 'user/apple-audio/tools/cutoff-low-check/native/Cargo.toml',
                  '--bin', 'apple-audio-cutoff-low-check'])
    release = work / 'actors/aarch64-unknown-none/release'
    names = [n for _, n in ACTORS] + ['apple-audio', 'apple-pinctrl', 'apple-audio-cutoff-low-check']
    for name in names:
        (modules / name).write_bytes(compact((release / name).read_bytes()))
    (modules / 'unix-netd').write_bytes(compact(a.netd.read_bytes()))
    if a.mode == 'service':
        (modules / 'apple-audio-stream-test').write_bytes(
            compact((release / 'apple-audio-stream-test').read_bytes()))
        names.append('apple-audio-stream-test')
    if a.mode in ('model', 'service'):
        assert a.model, '--mode model/service needs --model'
        (modules / 'dross-speaker-model').write_bytes(compact(a.model.read_bytes()))
        names.append('dross-speaker-model')
    run(['cargo', 'build', '--locked', '--release', '--config', 'profile.release.debug=0',
         '--target', 'aarch64-unknown-none-softfloat', '--target-dir', work / 'kernel', '-p', 'dross'],
        env=dict(env, DROSS_A64_INIT=str(modules / 'init')))
    out.mkdir(parents=True)
    run(['python3', '-B', DROSS / 'aarch64/image.py',
         work / 'kernel/aarch64-unknown-none-softfloat/release/dross', out / 'kernel.Image'])
    image = (out / 'kernel.Image').read_bytes()
    assert image.count((modules / 'init').read_bytes()) == 1
    boot_profiles.require_kernel(image)
    base_data(a.base_bundle, modules)
    conf = configuration(a.mode)
    (out / 'init.conf').write_text(conf)
    profiles = out / boot_profiles.MEMBER
    profiles.write_bytes(boot_profiles.qualification(conf, PROFILES[a.mode]))
    selected = [(n, modules / n) for n in names + ['unix-netd', *BASE_DATA]]
    selected += [('init.conf', out / 'init.conf'), (boot_profiles.MEMBER, profiles)]
    pack(out / 'desktop.bundle', sorted(selected), include_entropy=False)
    head = subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip()
    dirty = bool(subprocess.check_output(['git', '-C', str(ROOT), 'status', '--porcelain'], text=True))
    for name in ('kernel.Image', 'desktop.bundle', 'init.conf'):
        print(name, hashlib.sha256((out / name).read_bytes()).hexdigest())
    print('source', head, 'dirty' if dirty else 'clean')


if __name__ == '__main__':
    main()
