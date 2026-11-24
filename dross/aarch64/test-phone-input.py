#!/usr/bin/env python3
"""Exercise the phone's lock, touch keyboard and navigation in a native AArch64 VM.
Uses the real window server, keyboard and private settings store, with an ephemeral data disk.
No browser ELF or Linux userspace needed for this input-only guest.
"""
import argparse
import json
import subprocess
import tempfile
import time
from pathlib import Path

import phone


def build():
    root = phone.ROOT
    subprocess.run([root / 'aarch64/build.sh'], cwd=root, check=True)
    cargo = ['cargo', 'build', '--release', '--no-default-features', '--target', 'aarch64-unknown-none']
    subprocess.run([*cargo, '-p', 'init', '-p', 'virtiod', '-p', 'fsd', '-p', 'dross-serviced', '-p', 'service-check', '-p', 'powerd',
                    '--features', 'virtiod/native,powerd/native', '--bin','init','--bin','virtiod','--bin','fsd','--bin','serviced','--bin','audio-fake','--bin','powerd'], cwd=root, check=True)
    subprocess.run([*cargo, '-p', 'oscar-desktop-native', '-p', 'oscar-ui-native', '-p', 'oscar-keyboard', '-p', 'oscar-settingsd', '-p', 'oscar-launcher', '-p', 'oscar-notepad', '-p', 'oscar-chat',
                    '--features', 'oscar-desktop-native/native,oscar-ui-native/native,oscar-keyboard/native,oscar-settingsd/native,oscar-launcher/native,oscar-notepad/app,oscar-chat/gui',
                    '--bin', 'oscar-session', '--bin', 'oscar-windowd', '--bin', 'oscar-inputcheck', '--bin', 'oscar-keyboard',
                    '--bin', 'oscar-settingsd', '--bin', 'oscar-launcher', '--bin', 'oscar-notepad', '--bin', 'oscar-chat-gui'], cwd=root / 'desktop', check=True)
    subprocess.run(['cargo', 'build', '--release', '-p', 'oscar-keyboard', '--example', 'layout'], cwd=root / 'desktop', check=True)


def configuration(w, h, scale, lock):
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in phone.FONTS)
    return f"""channel seat
channel launch
channel audioadmin
channel launchview
channel fsadmin
channel disk
channel fsready
channel settings
channel settingsadmin
channel settingsview
channel keyboard
channel inputcheck
channel powersystem
channel sessiondone
channel powermenu
channel powerready
broker @audioadmin=admin/audio @launchview=view/launcher %rules/launcher=audio:audio,files:files @fsadmin=admin/files @settingsadmin=admin/settings @settingsview=view/settingsd %rules/settingsd=settings:files,files:files
native virtiod @disk=disk @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @seat=seat @display=display %base=$virtio-base %count=$virtio-count %irq=$virtio-irq %display-phys=$display-phys %width=$display-width %height=$display-height %stride=$display-stride
service fsd @disk=block @fsadmin=services @fsready=ready %files-root=/home %settings-root=/settings %format=1 %uuid={phone.DISK_UUID} %writable=1
require fsready 60000 7265616479
service powerd @resource/system=system-reset @powersystem=system @sessiondone=session @powermenu=power-menu @powerready=ready
require powerready 5000 7265616479
service audio-fake @audioadmin=services
service oscar-settingsd @settings=window @settingsadmin=admin @settingsview=services
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher @settings=settings @keyboard=client/keyboard @inputcheck=client/inputcheck %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %scale={scale} %mobile=1 %phone-lock={int(lock)} %boot-epoch=1795460000
native oscar-launcher @launch=windowd @launchview=services @powermenu=power-menu @module/oscar-notepad=module/oscar-notepad @module/oscar-chat-gui=module/oscar-chat-gui %touch=1 %max-width={w-8} %max-height={h-64} %screen-width={w} %screen-height={h} {fonts}
native oscar-keyboard @keyboard=window %width={w} %screen-height={h}
native oscar-inputcheck @inputcheck=window {fonts}
require sessiondone 86400000 646f6e65
reboot powersystem
"""


def check(qmp, child, out, dims, scale, layout, lock):
    width,height=dims
    w,h=width//scale,height//scale
    def tap(x,y): qmp.tap(round(x*scale),round(y*scale),width,height)
    def screen(name): return qmp.screen(out,name,dims)
    def finger(x,y,x2,y2):
        qmp.touch(0,'begin',int(x*scale),int(y*scale),width,height)
        qmp.touch(0,'begin',int(x2*scale),int(y2*scale),width,height)
        qmp.touch(0,'end',int(x2*scale),int(y2*scale),width,height)
    phone.wait_for(child,out/'qemu.log','inputcheck: ready',30)
    if lock:
        # Only a ready, confirmed-empty private store exposes enrollment.
        end = time.monotonic()+16
        while True:
            pixels=screen('lock')
            px=(round((h-106)*scale)*width+round((w/2-60)*scale))*3
            if pixels[px:px+3] == bytes.fromhex('aaaaaa'): break
            if time.monotonic()>end: raise RuntimeError('no enrollment button on the Lock Screen')
            time.sleep(.2)
        tap(w/2,h-106)
        screen('set-passcode')
        for _ in range(2):
            for key in '583194': qmp.key(key)
        end = time.monotonic()+16
        while True:
            pixels=screen('enrolled')
            px=(round((h-54)*scale)*width+round((w/2-60)*scale))*3
            if pixels[px:px+3] == bytes.fromhex('aaaaaa'): break
            if time.monotonic()>end: raise RuntimeError('no unlock button after enrollment')
            time.sleep(.2)
        # A long hold can open the system power dialog over a PIN-protected phone.
        # Outside touches stay in the dialog. Cancel returns to the same locked screen.
        qmp.key('power 1250')
        phone.wait_for(child,out/'qemu.log','launcher: power dialog shown',8)
        time.sleep(.6)
        # Ignore the clock face, which can advance while the dialog is open.
        def lower_half(frame):
            return frame[(height//2)*width*3:]
        over_lock=lower_half(screen('power-over-lock'))
        if over_lock==lower_half(pixels): raise RuntimeError('power dialog did not appear over the Lock Screen')
        tap(w/2,h-54)
        if lower_half(screen('power-after-outside-touch'))!=over_lock:
            raise RuntimeError('touch outside the power dialog changed the locked screen')
        qmp.key('esc')
        phone.wait_for(child,out/'qemu.log','launcher: power dialog: Cancel',5)
        end=time.monotonic()+5
        while lower_half(screen('power-cancelled'))!=lower_half(pixels):
            if time.monotonic()>end: raise RuntimeError('Cancel did not restore the PIN-protected Lock Screen')
            time.sleep(.15)
        finger(w/2,h-8,w/2,h-95)
        for key in '583194': qmp.key(key)
        time.sleep(1.5)
    top=h-layout['strip']-layout['height']
    def key(name):
        cap=next(c for c in layout['keys'] if c['name']==name)
        x,y,cw,ch=cap['rect']
        return x+cw/2,top+y+ch/2
    # The inputcheck window may publish its initial state before the keyboard connects. Focus by tap.
    tap(40,102 if not (w>h and w<1000) else 66)
    time.sleep(.3)
    screen('keyboard')
    for c in 'hel': tap(*key(c))
    def three(start,end):
        def frame(phase,positions):
            events=[]
            for slot,x in enumerate(positions):
                track=-1 if phase=='end' else slot+1
                events.append({'type':'mtt','data':{'type':phase,'slot':slot,'tracking-id':track,'axis':'x','value':0}})
                if phase!='end':
                    for axis,value in [('x',round(x*scale*32767/(width-1))),('y',round(edit_y*scale*32767/(height-1)))]:
                        events.append({'type':'mtt','data':{'type':'data','slot':slot,'tracking-id':track,'axis':axis,'value':value}})
            qmp.command('input-send-event',events=events)
            time.sleep(.12)
        frame('begin',start); frame('begin',end); frame('end',end)
    edit_y=66 if w>h and w<1000 else 102
    close=(116,150,184)
    spread=(65,150,235)
    qmp.key('ctrl-a')
    three(spread,close)                 # Copy the existing selection without moving the caret.
    qmp.key('backspace')
    def ink(name):
        pixels=screen(name)
        crop=b''.join(pixels[(y*width+14*scale)*3:(y*width+56*scale)*3:3] for y in range((edit_y-12)*scale,(edit_y+10)*scale))
        return sum(value<96 for value in crop)
    empty=ink('edit-empty')
    three(close,spread)                 # Paste
    filled=ink('edit-pasted')
    if filled<=empty+12: raise RuntimeError('three-finger paste did not restore copied text')
    three(close,tuple(x-55 for x in close))    # Undo paste
    undone=ink('edit-undone')
    if undone>=filled-12: raise RuntimeError('three-finger swipe did not undo')
    three(close,tuple(x+55 for x in close))    # Redo paste
    if ink('edit-redone')<=undone+12: raise RuntimeError('three-finger swipe did not redo')
    for c in 'lo': tap(*key(c))
    phone.wait_for(child,out/'qemu.log','inputcheck: case 0 passed',8)
    tap(*key('Hide'))
    time.sleep(.2)
    hidden=screen('hidden')
    tap(w-28,h-24)
    time.sleep(.2)
    if screen('reopened')==hidden: raise RuntimeError('keyboard did not reopen')
    finger(w/2,h-6,w/2,h-90)
    time.sleep(.3)
    screen('home')

    # Pull from the status bar, switch to Clock and leave a three-second timer running.
    finger(w/2,3,w/2,104)
    time.sleep(.15)
    frame_w,frame_h=min(w-20,400),min(h-12,342)
    frame_x,frame_y=(w-frame_w)//2,(h-frame_h)//2
    history=screen('notifications-empty')
    def pixel(frame,x,y):
        i=(round(y*scale)*width+round(x*scale))*3
        return frame[i:i+3]
    if pixel(history,frame_x+5,frame_y+68)!=bytes.fromhex('8f999f'):
        raise RuntimeError('status-bar pull did not open notifications')
    tap(frame_x+25,frame_y+26)
    tap(frame_x+30,frame_y+128)           # -1 minute, clamped to one second
    for _ in range(2): tap(frame_x+frame_w-32,frame_y+176)
    screen('timer')
    tap(w/2,frame_y+frame_h-32)
    tap(frame_x+frame_w-24,frame_y+28)
    if lock:
        qmp.key('power')
        time.sleep(.25)
        asleep=screen('sleeping-timer')
        if any(asleep): raise RuntimeError('power did not lock the phone')
    time.sleep(3.2)
    phone.wait_for(child,out/'qemu.log','16800 frames in 1 writes',8)
    if lock:
        alert=screen('lock-timer-finished')
        by=min(h//2+16,h-178)+22
        if pixel(alert,w//2+8,by)!=bytes.fromhex('aaaaaa'):
            raise RuntimeError('expired timer did not wake lock screen with Dismiss')
        tap(w//2-55,by)
        for key in '583194': qmp.key(key)
        time.sleep(1.5)
        result=screen('unlocked-clock')
        if pixel(result,frame_x+5,frame_y+68)!=bytes.fromhex('8f999f'):
            raise RuntimeError('Open did not return to Clock after authentication')
    else:
        finger(w/2,3,w/2,104)
        time.sleep(.2)
        result=screen('timer-history')
        if result==history: raise RuntimeError('expired timer missing from notifications')



def check_home(qmp,child,out,dims,scale,lock,reboot):
    width,height=dims
    w,h=width//scale,height//scale
    def tap(x,y): qmp.tap(round(x*scale),round(y*scale),width,height)
    def contact(phase,x,y): qmp.touch(0,phase,round(x*scale),round(y*scale),width,height)
    def screen(name): return qmp.screen(out,name,dims)
    phone.wait_for(child,out/'qemu.log','launcher: 2 programs',25)
    if reboot:
        phone.wait_for(child,out/'qemu.log','inputcheck: ready',25)
        if lock:
            time.sleep(1)
            qmp.key('ret')
            for digit in '583194': qmp.key(digit)
            time.sleep(1.5)
        contact('begin',w/2,h-5); contact('begin',w/2,h-98); contact('end',w/2,h-98)
    else:
        frame_w,frame_h=min(w-20,400),min(h-12,342)
        tap((w+frame_w)//2-24,(h-frame_h)//2+28)   # Close Clock / Notifications
    time.sleep(.3)
    cell_w=(w-24)//max(1,(w-24)//108)
    first_x=12+cell_w//2
    second_x=first_x+cell_w
    tile_y=32+8+2*(44+8)+4
    def favorite(frame):
        x,y=round((first_x+18)*scale),round((tile_y+6)*scale)
        i=(y*width+x)*3
        return frame[i:i+3]==bytes.fromhex('f3c54d')
    if not reboot:
        contact('begin',second_x,tile_y+25)
        time.sleep(.8)
        contact('end',second_x,tile_y+25)
        time.sleep(.2)
        screen('home-options')
        # Second app has Favorite, Earlier and Done.
        tap(w/2,(h-3*48)/2+12+22)
        # After favoriting it has Remove favorite and Done.
        tap(w/2,(h-2*48)/2+12+48+22)
        time.sleep(1)
    if not favorite(screen('home-favorite')):
        raise RuntimeError('favorite missing after reboot' if reboot else 'favorite was not pinned first')


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--no-build',action='store_true')
    p.add_argument('--device',choices=phone.DEVICES,default='6t')
    p.add_argument('--orientation',choices=['portrait','landscape'],default='portrait')
    p.add_argument('--out',required=True,type=Path)
    args=p.parse_args()
    if not args.no_build: build()
    out=args.out.resolve()
    out.mkdir(parents=True,exist_ok=False)
    device=phone.DEVICES[args.device]
    width,height=device['size'] if args.orientation=='portrait' else device['size'][::-1]
    scale=device['scale']
    lock=args.device!='deck'
    (out/'init.conf').write_text(configuration(width//scale,height//scale,scale,lock))
    layout=json.loads(subprocess.check_output([phone.ROOT/'desktop/target/release/examples/layout',str(width//scale),str(height//scale)],text=True))
    with tempfile.TemporaryDirectory(prefix='touch-',dir=phone.ROOT/'target') as tmp, tempfile.TemporaryDirectory(prefix='touch-qmp-') as sock:
        bundle=Path(tmp)/'modules'
        phone.pack(bundle,[(name,phone.NATIVE/name) for name in ['init','virtiod','fsd','serviced','audio-fake','powerd']]
            +[(name,phone.DESKTOP/name) for name in ['oscar-session','oscar-windowd','oscar-inputcheck','oscar-keyboard','oscar-settingsd','oscar-launcher','oscar-notepad','oscar-chat-gui']]
            +[(name,phone.ROOT/'desktop/fonts'/name) for name in phone.FONTS]+[('init.conf',out/'init.conf')])
        disk=Path(tmp)/'userdata.img'
        with disk.open('wb') as f: f.truncate(512 << 20)
        qmp_path=Path(sock)/'qmp'
        command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','3G',
                 '-global','virtio-mmio.force-legacy=false','-kernel',str(phone.ROOT/'target/dross-aarch64.Image'),'-initrd',str(bundle),
                 '-append',f'dross.display={width}x{height}','-device',f'virtio-gpu-device,xres={width},yres={height}',
                 '-drive',f'if=none,id=userdata,file={disk},format=raw','-device','virtio-blk-device,drive=userdata',
                 '-device','virtio-keyboard-device','-device','virtio-tablet-device','-device','virtio-multitouch-device','-display','none',
                 '-serial',f'file:{out}/qemu.log','-monitor','none','-qmp',f'unix:{qmp_path},server=on,wait=off','-nic','none','-no-reboot']
        for reboot in [False,True]:
            run=out/'reboot' if reboot else out
            run.mkdir(exist_ok=True)
            command[command.index('-serial')+1]=f'file:{run}/qemu.log'
            with (run/'qemu-stderr.log').open('wb') as err, subprocess.Popen(command,stderr=err,stdout=err) as child:
                qmp=None
                try:
                    phone.wait_for(child,run/'qemu.log','windowd: first frame',60)
                    qmp=phone.Qmp(qmp_path)
                    if not reboot:
                        check(qmp,child,out,(width,height),scale,layout,lock)
                    check_home(qmp,child,run,(width,height),scale,lock,reboot)
                finally:
                    if qmp: qmp.close()
                    child.terminate()
                    try: child.wait(timeout=5)
                    except subprocess.TimeoutExpired: child.kill()
    print('PASS', args.device, args.orientation)

if __name__=='__main__': main()
