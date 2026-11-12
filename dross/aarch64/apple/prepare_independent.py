#!/usr/bin/env python3
"""Compose the current eleven-app software desktop from owned builds and pinned data.

No installation, proxy, device or disk access. The donor control is used only for
its reviewed hardware service wiring; every executable module is a current build.
"""
import argparse
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

ROOT=Path(__file__).resolve().parents[3]
sys.path[:0]=[str(ROOT/'dross/rv64'),str(ROOT/'dross/desktop/tools')]
from pack import encode,unpack
from module import compact
from native_elf import inspect
from root_modules import relocate,manifest as root_manifest
from app_catalog import catalog,entries
PINS={'control-manifest.json':'c7f3e7381641038d02128762f67a1e7fe4c1ab1f4fbea707904035639c8c3ef9',
      'rootfs.tar':'90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318',
      'tpmtfw-j413.bin':'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'}
UUID='5427c868-97ce-40d8-8ada-0cab94b35735'
KEYS='/disk/dross-m2/keys'


def sha(data):return hashlib.sha256(data).hexdigest()


def configuration(base,fonts,apps):
    # Keep the reviewed per-board service wiring. Replace the timed control UI
    # and developer SSH commands with the ordinary software desktop/service graph.
    # powerd ends the session (watchdog lifetime, launcher Restart/Shut Down) and restarts through the SMC after init
    # has unmounted the disks; that returns hallow to m1n1 in about 27 s instead of a watchdog reset.
    lines=['channel bootstate','channel smcpower','channel smcsystem','channel powersystem','channel powermenu','channel powerready']
    if 'channel sessiondone\n' in base:base=base.replace('channel sessiondone\n','channel sessiondone 2\n')
    for line in base.splitlines():
        if line.startswith(('native-check oscar-composition','sleep ','check ','start ','require netready')):continue
        if line.startswith('broker '):line+=' @bootstate=view/bootstate %rules/bootstate=files:files'
        if line.startswith('native apple-smc '):line+=' @smcpower=power @smcsystem=restart'
        if line.startswith('native fsd '):
            if f'%uuid={UUID}' not in line or '%partition=2' not in line or '%files-root=/dross-m2/home' not in line:raise ValueError('external filesystem identity changed')
            line+=' %writable=1'
        lines.append(line)
        if line.startswith('require smcready '):
            lines+=['native powerd @smcpower=smc @smcsystem=smc-system @powersystem=system @sessiondone=session @powermenu=power-menu @powerready=ready',
                    'require powerready 5000 7265616479']
        if line.startswith('require fsready '):lines.append('native-check apple-boot-state 0 @bootstate=services')
    grants=' '.join('@module/'+name+'=module/'+name for name in apps)
    fonts=' '.join('@/usr/share/fonts/'+name+'=file/'+name for name in fonts)
    lines.extend([
        'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none %width=$display-width %height=$display-height %stride=$display-stride %offset=$display-offset %format=$display-format %scale=2',
        f'native oscar-launcher @launch=windowd @services=services @module/apps.conf=apps {grants} {fonts} @module/en-words.txt=grant/oscar-scrawl/file/en-words.txt @module/webb3-ca=grant/oscar-webb3/ca @module/lichess-ca=grant/oscar-lichess/ca %start=notepad %source-path=/disk/dross-m2/home %epoch=$boot-epoch %iwad=/freedoom1.wad %quake=/root/quake %LD_LIBRARY_PATH=/usr/lib:/lib %EGL_PLATFORM=surfaceless %LIBGL_ALWAYS_SOFTWARE=1 %GALLIUM_DRIVER=softpipe @powermenu=power-menu',
        # SSH after the desktop: the wait is bounded and non-fatal without Ethernet. The
        # host key is created on first use (-R) under /etc/dropbear, which points at the
        # external disk outside the Files root, so it persists across boots and updates.
        'wait netready 30000',
        f'check /bin/busybox 0 mkdir -p {KEYS}',
        # Something leaves an empty /etc/dropbear in the RAM root; ln would link inside it.
        'check /bin/busybox 0 rm -rf /etc/dropbear',
        f'check /bin/busybox 0 ln -s {KEYS} /etc/dropbear',
        'start /usr/sbin/dropbear -F -s -R -p 22',
        # Read-only internal SSD check: boots ANS, reads the GPT blocks, logs their hashes and stops ANS again.
        'native-check apple-ans 0 ' + ' '.join(f'@resource/apple-ans-{n}={n} %{n}-base=$apple-ans-{n}-base %{n}-size=$apple-ans-{n}-size'
                                               for n in ('coprocessor', 'nvme', 'sart'))
        + ' @resource/apple-ans-dma=dma %mailbox-offset=$apple-ans-mailbox-offset %check=1',
        # An installed boot's watchdog has no lifetime and never reports done; the launcher's menu ends it. A year,
        # so an installed machine is never restarted by this wait (90000000 ms would be 25 hours).
        'require sessiondone 31536000000 646f6e65','reboot powersystem'])
    return '\n'.join(lines)+'\n'


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--inputs',type=Path,required=True);p.add_argument('--kernel',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
    inputs=a.inputs.resolve();out=a.out.resolve();kernel=a.kernel.resolve()
    if not inputs.is_relative_to(ROOT/'dross/target') or not out.is_relative_to(ROOT/'dross/target') or not kernel.is_relative_to(ROOT/'target') or out.exists():raise ValueError('new owned output and owned inputs required')
    source=subprocess.check_output(['git','-C',ROOT,'rev-parse','HEAD'],text=True).strip()
    if subprocess.check_output(['git','-C',ROOT,'status','--porcelain'],text=True).strip():raise ValueError('clean source commit required')
    for name,digest in PINS.items():
        if sha((inputs/name).read_bytes())!=digest:raise ValueError('input hash mismatch '+name)
    native=ROOT/'target/independent-cargo/aarch64-unknown-none/release'
    desktop=ROOT/'target/independent-desktop/aarch64-unknown-none/release'
    hosted=ROOT/'target/independent-hosted/aarch64-unknown-linux-musl/release'
    paths={name:native/name for name in ('init','unixd','fsd','serviced','apple-watchdog','apple-usbd','apple-smc','apple-mtp','apple-boot-state','apple-ans','powerd')}
    paths.update({name:desktop/name for name in ('oscar-session','oscar-windowd','oscar-launcher','oscar-notepad','oscar-scrawl','oscar-six','oscar-controls','oscar-webb3','oscar-lichess','oscar-chat-gui','oscar-terminal')})
    paths.update({name:hosted/name for name in ('oscar-term','six-run','oscar-doom')})
    paths.update({'oscar-python':ROOT/'dross/target/micropython/cargo/aarch64-unknown-none/release/oscar-python',
                  'oscar-quakegl':ROOT/'dross/desktop/target/quakegl-musl-aarch64/bin/oscar-quakegl',
                  'unix-netd':ROOT/'dross/unix/target/aarch64/native/aarch64-unknown-none/release/unix-netd'})
    hosted_names={'oscar-term','six-run','oscar-doom','oscar-quakegl'}
    modules={}
    builds={}
    for name,path in paths.items():
        raw=path.read_bytes();info=inspect(raw,native=name not in hosted_names)
        modules[name]=raw if name in hosted_names else compact(raw)
        builds[name]={'path':str(path.relative_to(ROOT)),'input_sha256':sha(raw),'module_sha256':sha(modules[name]),'elf':info}
    data=(inputs/'rootfs.tar').read_bytes()
    fonts=[]
    with tarfile.open(fileobj=io.BytesIO(data),mode='r:') as archive:
        for font in sorted((ROOT/'dross/desktop/fonts').glob('*')):
            if font.suffix not in ('.ttf','.otf'):continue
            if archive.extractfile('usr/share/fonts/'+font.name).read()!=font.read_bytes():raise ValueError('font generation mismatch '+font.name)
            fonts.append(font.name)
    app_list=catalog('aarch64');app_names={row[1] for row in entries(app_list)}|{'six-run','oscar-terminal'}
    if len(entries(app_list))!=11 or not app_names<=modules.keys():raise ValueError('incomplete production app graph')
    base=json.loads((inputs/'control-manifest.json').read_text())['cohorts']['cpu']['configuration']
    if sha(base.encode())!='1635e6b757c06b5a0fd782357fc40db7c0b2e2d7384c20e1478f28e1f65fba7a':raise ValueError('control wiring receipt mismatch')
    conf=configuration(base,fonts,sorted(app_names))
    modules.update({'rootfs.tar':data,'tpmtfw-j413.bin':(inputs/'tpmtfw-j413.bin').read_bytes(),'apps.conf':app_list,
                    'en-words.txt':(ROOT/'dross/desktop/scrawl/data/en-words.txt').read_bytes(),
                    'webb3-ca':(ROOT/'dross/desktop/webb3/ca/roots.pem').read_bytes(),'lichess-ca':(ROOT/'dross/desktop/lichess/ca/roots.pem').read_bytes()})
    relocated_manifest=root_manifest(modules)
    modules,conf=relocate(modules,conf);modules['init.conf']=conf.encode()
    out.mkdir(parents=True);(out/'desktop.bundle').write_bytes(encode(modules.items()));shutil.copyfile(kernel,out/'kernel.Image');(out/'init.conf').write_text(conf)
    record={'source':source,'dirty':False,'root_union':'14985a81b3d968576b61f4406f8b08f2749a3604','board':'apple,j413','application_count':11,'module_count':len(modules),
            'filesystem_uuid':UUID,'filesystem_root':'/dross-m2/home','filesystem_writable':True,
            'inputs':PINS,'executables':builds,'root_services':relocated_manifest,
            'data_provenance':'Byte-exact accepted rootfs/trackpad donor receipts, current tracked fonts/dictionary/CAs. Embedded hosted root utilities retain their accepted generation; production unixd loader compatibility checked on CPU, no rebuilt-utility claim.',
            'clock':'Requires native target RTC counter/offset; no host/bundled epoch or entropy',
            'identity':'Public installation ID and opaque settings via Files; SSH host key created once in '+KEYS+' on the external disk',
            'files':{name:{'bytes':(out/name).stat().st_size,'sha256':sha((out/name).read_bytes())} for name in ('kernel.Image','desktop.bundle','init.conf')}}
    (out/'manifest.json').write_text(json.dumps(record,indent=2)+'\n')
    print(out)

if __name__=='__main__':main()
