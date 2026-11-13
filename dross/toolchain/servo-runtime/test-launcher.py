#!/usr/bin/env python3
"""Real Servo WebView through production CPU damage windowd in an ARM64 guest."""
import argparse, hashlib, json, platform, subprocess, sys
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
sys.dont_write_bytecode=True
sys.path.insert(0,str(REPO/'dross/rv64'))
from module import compact
from pack import pack

def sha(p):return hashlib.file_digest(p.open('rb'),'sha256').hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for key in ['kernel','init','windowd','session','script','supervisor','browser','controller','launcher','font','font-bold','tls-roots','work','out']:
  p.add_argument('--'+key,type=Path,required=True)
 p.add_argument('--format',choices=['bgr','rgb','x2r10g10b10'],default='bgr')
 net=p.add_argument_group('network page','Load URL over the guest network (QEMU user networking: the host is 10.0.2.2) instead of the built-in page.')
 net.add_argument('--url');net.add_argument('--title',help='The page title the script waits for; write a space as %%20')
 net.add_argument('--flow',choices=['full','load'],default='full',help='full: the fixture page interaction; load: load, then close')
 for key in ['virtiod','netd','serviced']:net.add_argument('--'+key,type=Path)
 net.add_argument('--disk',type=Path,help='ext4 image for fsd; the browser keeps its profile in /home/.apps there')
 net.add_argument('--fsd',type=Path)
 a=p.parse_args()
 if a.url:assert a.title and a.virtiod and a.netd and a.serviced,'a network page needs --title, --virtiod, --netd and --serviced'
 assert not a.disk or a.url and a.fsd,'--disk needs --url and --fsd'
 work=a.work.resolve();out=a.out.resolve();work.mkdir(exist_ok=False);out.mkdir(exist_ok=False)
 modules=[];inputs={}
 extra=[('virtiod',a.virtiod),('unix-netd',a.netd),('serviced',a.serviced)] if a.url else []
 extra+=[('fsd',a.fsd)] if a.disk else []
 for name,path in extra+[('init',a.init),('oscar-windowd',a.windowd),('oscar-session',a.session),('servo-window-script',a.script),('oscar-native-supervisor',a.supervisor),('oscar-browser-window',a.browser),('servo-launcher-check',a.controller),('oscar-launcher',a.launcher)]:
  path=path.resolve();dst=work/name;dst.write_bytes(compact(path.read_bytes()));modules.append((name,dst));inputs[str(path)]={'sha256':sha(path),'module_sha256':sha(dst)}
 grants=' @module/oscar-launcher=launcher @module/oscar-session=session @module/servo-window-script=script @module/oscar-windowd=windowd @module/oscar-native-supervisor=supervisor @module/oscar-browser-window=browser'
 values=' %format='+a.format
 for module,role,length,digest,path in [
  ('font','font/noto-sans','font-bytes/noto-sans','font-sha256/noto-sans',a.font),
  ('font-bold','font/noto-sans-bold','font-bytes/noto-sans-bold','font-sha256/noto-sans-bold',a.font_bold),
  ('tls-roots','asset/tls-roots','asset-bytes/tls-roots','asset-sha256/tls-roots',a.tls_roots)]:
  path=path.resolve();assert 0<path.stat().st_size<=1<<20
  dst=work/module;dst.write_bytes(path.read_bytes());assert sha(dst)==sha(path)
  modules.append((module,dst));inputs[str(path)]={'sha256':sha(path),'bytes':path.stat().st_size}
  grants+=f' @module/{module}={role}';values+=f' %{length}={path.stat().st_size} %{digest}={sha(path)}'
 network=''
 if a.url:
  files=bool(a.disk)
  network=('channel services\nchannel ethernet\nchannel netready\nchannel netadmin\nchannel resolver\n'
   +('channel disk\nchannel fsadmin\nchannel fsready\n' if files else '')
   +'broker @netadmin=admin/net @services=view/desktop'+(' @fsadmin=admin/files %rules/desktop=files:files,net/connect:network\n' if files else ' %rules/desktop=net/connect:network\n')
   +'native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @ethernet=ethernet'+(' @disk=disk' if files else '')+' %base=$virtio-base %count=$virtio-count %irq=$virtio-irq\n'
   +('native fsd @disk=block @fsadmin=services @fsready=ready %writable=1 %files-root=/home %epoch=$boot-epoch\nrequire fsready 60000 7265616479\n' if files else '')+
   'native unix-netd @ethernet=ethernet @netadmin=services @netready=ready @resolver=native/resolver %dns-server=10.0.2.3\n'
   'require netready 30000 7265616479\n')
  grants+=' @services=services @resolver=resolver';values+=f' %browser-url={a.url} %page-title={a.title} %flow={a.flow}'
  assert ' ' not in a.url+a.title,'init.conf words cannot contain spaces'
 config=work/'init.conf';config.write_text('check-timeout 90000\n'+network+'native-check servo-launcher-check 0'+grants+values+'\nreboot\n');modules.append(('init.conf',config));bundle=work/'modules.bundle';pack(bundle,modules)
 kernel=a.kernel.resolve();inputs[str(kernel)]={'sha256':sha(kernel)}
 command=['qemu-system-aarch64','-name','Servo real window CPU gate','-machine','virt,gic-version=3','-accel','hvf' if platform.system()=='Darwin' else 'kvm','-cpu','host','-smp','4','-m','1G','-kernel',str(kernel),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']+(['-global','virtio-mmio.force-legacy=false','-netdev','user,id=net','-device','virtio-net-device,netdev=net'] if a.url else [])+(['-drive',f'if=none,id=disk,format=raw,file={a.disk.resolve()}','-device','virtio-blk-device,drive=disk'] if a.disk else [])
 scopes=['dross/kernel','dross/abi','dross/user/rt','dross/user/init','dross/toolchain','dross/desktop/native','dross/desktop/launcher','dross/desktop/core','dross/desktop/supervisor','dross/desktop/browser','dross/desktop/text','dross/desktop/ui','dross/desktop/intl','dross/desktop/msgc']
 names=subprocess.check_output(['git','ls-files','--cached','--others','--exclude-standard','--',*scopes],cwd=REPO,text=True).splitlines();sources={n:sha(REPO/n) for n in sorted(set(names)) if (REPO/n).is_file() and 'target' not in Path(n).parts}
 (out/'source.json').write_text(json.dumps({'head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip(),'files':sources},indent=2)+'\n')
 (out/'inputs.json').write_text(json.dumps({'command':command,'inputs':inputs,'configuration':config.read_text(),'bundle_sha256':sha(bundle),'hardware_actions':0,'scope':'Real Servo software context, public fonts and production CPU damage windowd; no GPU or physical display acceptance.'},indent=2)+'\n')
 timed_out=False
 with (out/'serial.log').open('w') as log:
  try:code=subprocess.run(command,cwd=REPO,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,timeout=95).returncode
  except subprocess.TimeoutExpired:code=-1;timed_out=True
 text=(out/'serial.log').read_text();interaction=[
  'servo-script: real page text and initial FrameDone PASS',
  'servo-script: DOM exact keyboard a and completed green frame PASS',
  'servo-script: DOM pointer click and completed blue frame PASS',
  'servo-script: real Configure 600x500, PresentConfigured/FrameDone and yellow frame PASS','browser: resize=600x500']
 required=[
  'servo-script: ordinary launcher APPC registration PASS',
  'servo-script: ordinary launcher supervised retirement PASS',
  'launcher: started oscar-browser-window supervised',
  'launcher: owned session children reaped PASS',
  *(interaction if a.flow=='full' else [f'servo-script: page title "{a.title.replace("%20"," ")}" and completed frame PASS']),
  *([f'servo-script: expecting page title="{a.title.replace("%20"," ")}" flow={a.flow}'] if a.url else []),
  'servo-script: title-bar close and final FrameDone PASS',
  'servo-script: bounded interaction acceptance PASS',
  'servo-launcher: ordinary launcher, real Servo, production session/windowd, final FrameDone and cleanup PASS format='+a.format,
  'snapshot_pending=0','browser: close requested','browser: stopped frames=',
  'native-supervisor: child exit=0 faults=0 failure=None',
  'servo-launcher-check exited with Ok(0)','all checks passed','aarch64: shutdown (success)']
 checks={v:v in text for v in required};unchanged=all(sha(REPO/n)==h for n,h in sources.items())
 passed=code==0 and not timed_out and all(checks.values()) and unchanged and not any(v in text for v in ['panicked at','panic on cpu','checks FAILED'])
 (out/'result.json').write_text(json.dumps({'passed':passed,'status':code,'timed_out':timed_out,'checks':checks,'source_unchanged':unchanged,'hardware_actions':0},indent=2)+'\n');print('real window CPU gate:',passed);return int(not passed)
if __name__=='__main__':raise SystemExit(main())
