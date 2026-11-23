#!/usr/bin/env python3
"""Actual-init ordinary launcher authority controls; mock CPU transports only."""
import argparse,hashlib,json,platform,subprocess,sys
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
sys.dont_write_bytecode=True
sys.path.insert(0,str(REPO/'dross/rv64'))
from module import compact
from pack import pack

def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for n in ['kernel','init','launcher','supervisor','probe','driver','asset','work','out']:p.add_argument('--'+n,type=Path,required=True)
 a=p.parse_args();work=a.work.resolve();out=a.out.resolve();work.mkdir();out.mkdir();inputs={};modules=[]
 for name,path in [('init',a.init),('oscar-launcher',a.launcher),('oscar-native-supervisor',a.supervisor),('servo-cohort-authority',a.probe),('servo-launcher-authority',a.driver)]:
  path=path.resolve();dst=work/name;dst.write_bytes(compact(path.read_bytes()));modules.append((name,dst));inputs[str(path)]={'sha256':sha(path),'module_sha256':sha(dst)}
 asset=a.asset.resolve();dst=work/'asset';dst.write_bytes(asset.read_bytes()+b'container tail not granted'.ljust(8192,b'!'));modules.append(('asset',dst));inputs[str(asset)]={'sha256':sha(asset)}
 values=' %start=browser %browser-page=fixture'
 roles=' @module/servo-cohort-authority=module/oscar-browser-window @module/oscar-native-supervisor=module/oscar-native-supervisor'
 for role,length,digest in [('asset/tls-roots','asset-bytes/tls-roots','asset-sha256/tls-roots'),('font/noto-sans','font-bytes/noto-sans','font-sha256/noto-sans'),('font/noto-sans-bold','font-bytes/noto-sans-bold','font-sha256/noto-sans-bold')]:
  roles+=' @module/asset='+role;values+=f' %{length}={asset.stat().st_size} %{digest}={sha(asset)}'
 # These malicious generic routes must never reach the fixed Browser bootstrap.
 roles+=' @module/asset=grant/oscar-browser-window/files @module/asset=grant/oscar-browser-window/device @module/asset=file/extra'
 values+=' %arg=--unexpected %open=forbidden %server=forbidden'
 lines=['check-timeout 30000','channel factory','channel ready','native servo-cohort-authority @factory=factory @ready=ready %role=factory','require ready 5000 7265616479']
 for i in range(6):
  lines += [f'channel window{i}',f'channel control{i}',f'channel done{i}']
  deny=i<5
  lines += [f'native servo-launcher-authority @window{i}=windowd @control{i}=control @done{i}=done @module/servo-cohort-authority=probe'+(' %deny=1' if deny else '')]
  v=values
  if i==0:v=v.replace(f'%font-bytes/noto-sans={asset.stat().st_size}','%font-bytes/noto-sans=1048577')
  if i==1:v=v.replace(f' %font-sha256/noto-sans={sha(asset)}','')
  if i==3:v+=f' %font-sha256/noto-sans={sha(asset)}'
  gpu='' if i==2 else ' @+factory=gpu'
  if i >= 2:
   v+=' %graphics-provider=native-vulkan'
   if i != 4:  # A complete profile must still fail before APPC if the driver grant is absent.
    gpu+=' @module/asset=vulkan-driver'
  lines += [f'native-check oscar-launcher 0 @window{i}=windowd @control{i}=control'+gpu+roles+v,f'require done{i} 1000 '+b'launcher-authority'.hex()]
 apps=work/'native-apps.conf';apps.write_text('draw oscar-native-renderer native 480x320 gpu Draw\n');modules.append(('native-apps.conf',apps))
 lines+=['channel drawfactory','channel drawready','channel drawwindow','channel drawcontrol','channel drawdone',
         'native servo-cohort-authority @drawfactory=factory @drawready=ready %role=reconnect-factory',
         'require drawready 5000 7265616479',
         'native servo-launcher-authority @drawwindow=windowd @drawcontrol=control @drawdone=done @module/servo-cohort-authority=probe %expect-program=oscar-native-renderer',
         'native-check oscar-launcher 0 @drawwindow=windowd @drawcontrol=control @module/native-apps.conf=apps '
         '@module/servo-cohort-authority=module/oscar-native-renderer @drawfactory=gpu @module/asset=vulkan-driver '
         '%graphics-provider=native-vulkan %gpu-bus=7 %LD_PRELOAD=/unused %start=draw',
         'require drawdone 1000 '+b'launcher-authority'.hex(), 'reboot'];conf=work/'init.conf';conf.write_text('\n'.join(lines)+'\n');modules.append(('init.conf',conf));bundle=work/'modules.bundle';pack(bundle,modules)
 kernel=a.kernel.resolve();inputs[str(kernel)]={'sha256':sha(kernel)}
 command=['qemu-system-aarch64','-name','ordinary launcher CPU authority','-machine','virt,gic-version=3','-accel','hvf' if platform.system()=='Darwin' else 'kvm','-cpu','host','-smp','4','-m','1G','-kernel',str(kernel),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
 scopes=['dross/kernel','dross/abi','dross/user/rt','dross/user/init','dross/desktop/launcher','dross/desktop/native','dross/desktop/supervisor','dross/toolchain/servo-runtime']
 files=subprocess.check_output(['git','ls-files','--cached','--others','--exclude-standard','--',*scopes],cwd=REPO,text=True).splitlines();sources={n:sha(REPO/n) for n in sorted(set(files)) if (REPO/n).is_file() and 'target' not in Path(n).parts}
 (out/'source.json').write_text(json.dumps({'head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip(),'files':sources},indent=2)+'\n');(out/'inputs.json').write_text(json.dumps({'command':command,'inputs':inputs,'configuration':conf.read_text(),'bundle_sha256':sha(bundle),'hardware_actions':0},indent=2)+'\n')
 timeout=False
 with (out/'serial.log').open('w') as log:
  try:code=subprocess.run(command,cwd=REPO,stdout=log,stderr=subprocess.STDOUT,stdin=subprocess.DEVNULL,timeout=35).returncode
  except subprocess.TimeoutExpired:code=-1;timeout=True
 text=(out/'serial.log').read_text();checks={n:n in text for n in ['launcher-authority: ordinary APPC and final window closure PASS','servo-authority: final renderer peer closure before child exit PASS','servo-authority: read-only Vulkan driver granted PASS','servo-authority: native app reconnected after renderer loss PASS','servo-authority: two CONNECT requests served distinct renderer peers PASS','launcher-authority: checked native renderer reaped before ACK PASS','graphics requires exactly one gpu grant(s), found 0','graphics requires exactly one vulkan-driver grant(s), found 0','servo-authority: font and CA snapshots are bounded, RO and non-duplicable PASS','native-supervisor: child exit=0 faults=0 failure=None','all checks passed','aarch64: shutdown (success)']}
 checks['five denied registrations']=text.count('invalid launch registers no window PASS')==5;checks['seven actual launcher exits']=text.count('oscar-launcher exited with Ok(0)')==7;checks['six verified managed retirement ACKs']=text.count('actual managed supervisor reaped before ACK PASS')==6
 unchanged=all(sha(REPO/n)==h for n,h in sources.items());passed=code==0 and not timeout and unchanged and all(checks.values()) and 'panicked at' not in text
 (out/'result.json').write_text(json.dumps({'passed':passed,'checks':checks,'status':code,'timed_out':timeout,'source_unchanged':unchanged,'hardware_actions':0,'scope':'Actual init/launcher/supervisor/capability lifecycle with mock CPU renderer transport; no GPU rendering claim.'},indent=2)+'\n');print('ordinary launcher authority:',passed);raise SystemExit(not passed)
if __name__=='__main__':main()
