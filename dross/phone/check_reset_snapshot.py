#!/usr/bin/env python3
"""Offline qualification of the fixed GPIO64-only build and its negative control."""
from pathlib import Path
import hashlib
import re
import subprocess
import sys

here=Path(__file__).resolve().parent
sys.path.insert(0,str(here.parent/'rv64'))
import pack, fdt, abl_sim

def audit(folder, diagnostic):
    image=(folder/'dross-enchilada.img').read_bytes()
    abl_sim.load(image,8)
    blob=(folder/'native.bundle').read_bytes(); assert blob in image
    conf=pack.unpack(blob)
    names={'init','init.conf','entropy.seed','boot-epoch'}
    if diagnostic: names.update(('dwc3d','phone-console-domain'))
    assert set(conf)==names
    tree=(folder/'dross-enchilada.dtb').read_bytes();assert tree in image
    chosen=fdt.parse(tree).find('/chosen').props
    assert 'dross,native-probe-watchdog' in chosen and 'dross,usb-session-ms' not in chosen and 'dross,deadline-guard' not in chosen
    assert ('dross,enchilada-reset-snapshot' in chosen)==diagnostic
    listing=subprocess.check_output(['nm',folder/'cargo/aarch64-unknown-none-softfloat/release/dross']);assert b'qcom' in listing
    for name in (b'capture_session',b'capture_stream',b'bottom_tx',b'enchilada_ngd',b'hfp_route'): assert name not in listing
    assert (b'enchilada_reset_snapshot' in listing)==diagnostic
    if diagnostic:
        assert chosen['dross,enchilada-reset-snapshot']==b'A6003-GPIO64-v1\0'
        lines=conf['init.conf'].decode().splitlines();assert len(lines)==5
        assert lines[0].split()==['native','phone-console-domain','@resource/qcom-ufs-power=resource/qcom-ufs-power','@resource/qcom-ufs-dma=resource/qcom-ufs-dma','%qcom-ufs-dma-group=$qcom-ufs-dma-group']
        assert lines[1]=='check-timeout 13500' and lines[2].startswith('native-check dwc3d 0 ')
        assert lines[-2:]==['sleep 500','reboot'] and '%usb-until-ms=12000' in lines[2] and 'ethernet' not in lines[2]
    else: assert conf['init.conf']==b'sleep 15000\nreboot\n'
    print(hashlib.sha256(image).hexdigest(), 'GPIO64 + bounded USB console only' if diagnostic else 'no GPIO snapshot or capture modules')

if __name__=='__main__':
    audit(Path(sys.argv[1]),False);audit(Path(sys.argv[2]),True)
    # Static only: never execute an AVFoundation command or enumerate capture devices.
    for name,pattern in [(here/'record_boot.py',r"'-i', 'C922 Pro Stream Webcam:none'"),(here.parent/'deck/camera-server.py',r"'-i', device \+ ':none'"),(here.parents[1]/'scripts/deck-camera.sh',r"-i 'C922 Pro Stream Webcam:none'")]:
        assert re.search(pattern,name.read_text()), name
    print('PASS: finite image admission and no host audio input in existing video commands')
