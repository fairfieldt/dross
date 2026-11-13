#!/usr/bin/env python3
"""Execute the private app/windowd/fsd cohort on a NEW generated AArch64 VM ext4 fixture."""
import argparse, hashlib, json, os, subprocess, sys, time, uuid
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
sys.path.insert(0,str(ROOT/'dross/rv64'))
from pack import pack
from module import compact

def sha(p):
    with Path(p).open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    for name in ('work','modules','image','evidence'):ap.add_argument('--'+name,type=Path,required=True)
    a=ap.parse_args();work=a.work.resolve();modules=a.modules.resolve();image=a.image.resolve();evidence=a.evidence.resolve()
    assert work.is_relative_to(ROOT/'target') and not work.exists()
    assert modules.is_relative_to(ROOT/'target') and image.is_relative_to(ROOT/'target')
    assert 'results' in evidence.parts and 'target' not in evidence.parts and not evidence.exists()
    work.mkdir(parents=True);evidence.mkdir(parents=True)
    seed=work/'seed';(seed/'home').mkdir(parents=True);(seed/'home/keep.txt').write_text('preserve unrelated VM fixture\n')
    disk=work/'generated.ext4';assert not disk.exists()
    e2=Path('/opt/homebrew/opt/e2fsprogs/sbin')
    command=[str(e2/'mke2fs'),'-q','-F','-t','ext4','-b','4096','-d',str(seed),str(disk),'64M']
    subprocess.run(command,check=True,cwd=ROOT)
    run=uuid.uuid4().hex;records={'run_id':run,'fixture':'generated VM ext4 over virtio block; no physical USB','commands':[command],'guests':[],'modules':{n:sha(modules/n) for n in ('init','fsd','virtiod','oscar-windowd','oscar-persistencecheck')},'Image':sha(image)}
    def save(): (evidence/'result.json').write_text(json.dumps(records,indent=2)+'\n')
    save()
    for phase in ('seed','cold'):
        conf=f"""check-timeout 240000
channel disk
native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @disk=disk %base=$virtio-base %count=$virtio-count %irq=$virtio-irq
native-check oscar-persistencecheck 0 @disk=block @module/fsd=fsd @module/oscar-windowd=windowd @module/oscar-persistencecheck=self @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf %phase={phase} %run-id={run}
reboot
"""
        cp=work/(phase+'.conf');cp.write_text(conf);(evidence/cp.name).write_text(conf)
        selected=[(n,modules/n) for n in records['modules']]+[('init.conf',cp),('NotoSans-Regular.ttf',ROOT/'dross/desktop/fonts/NotoSans-Regular.ttf')]
        bundle=work/(phase+'.bundle');pack(bundle,selected)
        cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','2G','-global','virtio-mmio.force-legacy=false','-kernel',str(image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none','-drive',f'if=none,id=disk,format=raw,file={disk},cache=writeback','-device','virtio-blk-device,drive=disk']
        started=time.monotonic();status=None
        try:
            with (evidence/(phase+'.log')).open('wb') as log:
                result=subprocess.run(cmd,cwd=ROOT,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,timeout=260)
                status=result.returncode
        finally:
            text=(evidence/(phase+'.log')).read_text(errors='replace')
            markers=[f'persistencecheck: {phase} exact bytes, app/window owners exit0, filesystem unmounted PASS','init: all checks passed','aarch64: shutdown (success)']
            if phase=='cold':markers+=['cold bytes before any app write PASS']
            checks={'exit0':status==0,'markers':all(s in text for s in markers),'no_panic':'panicked' not in text and 'panic on cpu' not in text,'controls':all(f'{p} child reaped and bytes verified PASS' in text for p in ('open','readonly','missing'))}
            records['guests'].append({'phase':phase,'command':cmd,'elapsed_s':time.monotonic()-started,'checks':checks,'log_sha256':sha(evidence/(phase+'.log'))});save()
        assert all(checks.values()),text[-10000:]
        expected=f'Dross Notepad persistence {run}\nExact UTF-8 readback: café\n'.encode()
        path=f'/home/notepad-persistence-{run}/note.txt'
        got=subprocess.run([str(e2/'debugfs'),'-R','cat '+path,str(disk)],capture_output=True,check=True).stdout
        assert got==expected,'independent ext4 byte readback'
        keep=subprocess.run([str(e2/'debugfs'),'-R','cat /home/keep.txt',str(disk)],capture_output=True,check=True).stdout
        assert keep==b'preserve unrelated VM fixture\n'
        r=subprocess.run([str(e2/'e2fsck'),'-fn',str(disk)],capture_output=True)
        (evidence/(phase+'-fsck.log')).write_bytes(r.stdout+r.stderr);assert r.returncode==0
        records['guests'][-1].update(independent_exact_ext4_bytes=True,expected_sha256=hashlib.sha256(expected).hexdigest(),unrelated_file_preserved=True,readonly_fsck_exit=0);save()
    records['passed']=True;save();print(json.dumps(records,indent=2))

if __name__=='__main__':main()
