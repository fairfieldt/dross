#!/usr/bin/env python3
"""Finite native real-copy regression; run on a CPU builder, not physical devices."""
import argparse, hashlib, json, os, selectors, subprocess, sys, tempfile, time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
sys.path.insert(0,str(ROOT/'rv64'))
from pack import pack
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--output',type=Path,required=True)
p.add_argument('--expect',choices=['legacy','bounded'],required=True)
p.add_argument('--timeout',type=float,default=240)
a=p.parse_args();out=a.output.resolve();out.mkdir(parents=True,exist_ok=True)
env=dict(os.environ,CARGO_BUILD_JOBS='4',CARGO_TARGET_DIR=str(out/'cargo'))
def run(c,**kw):return subprocess.run(c,cwd=ROOT,env=env,check=True,**kw)
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
run(['cargo','build','--offline','--release','--target','riscv64gc-unknown-none-elf','--jobs','4','-p','rv-smoke','-p','init','-p','personality-test','--bin','rv-smoke','--bin','init','--bin','copy-space-test'])
native=out/'cargo/riscv64gc-unknown-none-elf/release'
env['DROSS_RV_INIT']=str(native/'rv-smoke')
run(['cargo','build','--offline','--release','--target','riscv64gc-unknown-none-elf','--jobs','4','-p','dross','--features','audit-test'])
run([sys.executable,'rv64/image.py',str(native/'dross'),str(out/'kernel.Image')])
conf=out/'init.conf';conf.write_text(f'native-check copy-space-test 0 @resource/system=system %cpu=1 %expect={a.expect}\nreboot\n')
# Init's bootstrap values use key=value tokens; archive the exact config.
modules=[('init',native/'init'),('copy-space-test',native/'copy-space-test'),('init.conf',conf)]
command=['qemu-system-riscv64','-machine','virt','-cpu','sifive-u54','-smp','4','-m','2G','-kernel',str(out/'kernel.Image'),'-nographic','-monitor','none','-no-reboot','-nic','none']
manifest={'expect':a.expect,'commands_jobs':4,'inputs':{n:{'path':str(v),'sha256':sha(v)} for n,v in modules},'kernel_sha256':sha(out/'kernel.Image'),'qemu_version':subprocess.check_output(['qemu-system-riscv64','--version'],text=True).splitlines()[0]}
with tempfile.TemporaryDirectory(prefix='.boot-',dir=out)as tmp:
 bundle=Path(tmp)/'modules';pack(bundle,modules);command+=['-initrd',str(bundle)];manifest['command']=command
 (out/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
 started=time.monotonic();content=bytearray()
 with (out/'qemu.log').open('wb')as log,subprocess.Popen(command,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,stdin=subprocess.DEVNULL)as proc:
  sel=selectors.DefaultSelector();sel.register(proc.stdout,selectors.EVENT_READ)
  try:
   while proc.poll()is None:
    if time.monotonic()-started>a.timeout:raise RuntimeError('copy-space QEMU timed out')
    if not sel.select(.1):continue
    data=os.read(proc.stdout.fileno(),65536)
    if not data:break
    content.extend(data);log.write(data);log.flush();sys.stdout.buffer.write(data);sys.stdout.buffer.flush()
    if b'panicked' in content or b'panic on cpu' in content or b'halted (failure)' in content:raise RuntimeError('guest failure')
    if b'rv64: shutdown unavailable; halted (success)' in content:proc.terminate();break
   proc.wait(timeout=5)
   assert b'copy-space: all checks passed' in content and b'init: all checks passed' in content
   assert proc.returncode in (0,-15), proc.returncode
  finally:
   sel.close()
   if proc.poll()is None:proc.kill();proc.wait()
(out/'result.json').write_text(json.dumps({'passed':True,'expect':a.expect,'elapsed_seconds':time.monotonic()-started,'log_sha256':sha(out/'qemu.log')},indent=2)+'\n')
