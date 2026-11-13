#!/usr/bin/env python3
"""Actual-init native authority controls. CPU transport only; never a GPU backend."""
import argparse, hashlib, importlib.util, json, os, platform, subprocess, sys
from pathlib import Path
REPO=Path(__file__).resolve().parents[3]
sys.path.insert(0,str(REPO/'dross/rv64'))
from module import compact
from pack import pack

def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in ['kernel','init','carrier','authority','tls-roots','work','out']:p.add_argument('--'+name,type=Path,required=True)
 a=p.parse_args();work=a.work.resolve();out=a.out.resolve();work.mkdir(exist_ok=False);out.mkdir(exist_ok=False)
 modules=[];inputs={}
 for name,path in [('init',a.init),('oscar-servo-window-cohort',a.carrier),('servo-cohort-authority',a.authority)]:
  path=path.resolve();target=work/name;target.write_bytes(compact(path.read_bytes()));modules.append((name,target));inputs[str(path)]=sha(path)
 roots=a.tls_roots.resolve();target=work/'tls-roots';target.write_bytes(roots.read_bytes());modules.append(('tls-roots',target));inputs[str(roots)]=sha(roots)
 values=f' %child-name=oscar-browser-window %run-ms=10000 %arg=--window-fixture %asset-bytes/tls-roots={roots.stat().st_size} %asset-sha256/tls-roots={sha(roots)}'
 for font in ['noto-sans','noto-sans-bold']:
  values+=f' %font-bytes/{font}={roots.stat().st_size} %font-sha256/{font}={sha(roots)}'
 # These bytes are not parsed as fonts: this gate tests native authority only.
 # The separate real-WebView gate uses qualified public font files.
 roles=' @module/servo-cohort-authority=child @module/tls-roots=asset/tls-roots @module/tls-roots=font/noto-sans @module/tls-roots=font/noto-sans-bold'
 lines=['check-timeout 20000','channel factory','channel window','channel ready','channel good',
  'native servo-cohort-authority @factory=factory @ready=ready %role=factory',
  'require ready 5000 7265616479',
  'native servo-cohort-authority @window=window %role=window']
 negatives=[]
 for forbidden in ['display','input','files','network','device','system']:
  negatives.append((roles+' @module/tls-roots='+forbidden,values,' @+window=window'))
 negatives.extend([
  (roles,values,' @module/tls-roots=window'),
  (roles.replace('@module/tls-roots=font/noto-sans ', '@+factory=font/noto-sans '),values,' @+window=window'),
  (roles,values.replace('%arg=--window-fixture','%arg=--software'),' @+window=window'),
  (roles,values.replace(f'%font-bytes/noto-sans={roots.stat().st_size}','%font-bytes/noto-sans=1048577'),' @+window=window'),
  (roles,values.replace(f'%font-sha256/noto-sans={sha(roots)}',''),' @+window=window')])
 for i,(grants,scalars,window) in enumerate(negatives):
  lines.append(f'channel bad{i}')
  lines.append(f'native-check oscar-servo-window-cohort 1 @+factory=factory @bad{i}=session-control'+grants+window+scalars)
 lines.extend(['native-check oscar-servo-window-cohort 0 @+factory=factory @good=session-control'+roles+' @window=window'+values,'reboot'])
 conf=work/'init.conf';conf.write_text('\n'.join(lines)+'\n');modules.append(('init.conf',conf));bundle=work/'modules.bundle';pack(bundle,modules)
 kernel=a.kernel.resolve();inputs[str(kernel)]=sha(kernel)
 command=['qemu-system-aarch64','-name','Servo private carrier CPU authority','-machine','virt,gic-version=3','-accel','hvf' if platform.system()=='Darwin' else 'kvm','-cpu','host','-smp','4','-m','1G','-kernel',str(kernel),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
 names=subprocess.check_output(['git','ls-files','--cached','--others','--exclude-standard','--','dross/kernel','dross/abi','dross/user/rt','dross/user/init','dross/desktop/supervisor','dross/toolchain/servo-runtime'],cwd=REPO,text=True).splitlines();sources={n:sha(REPO/n) for n in sorted(set(names)) if (REPO/n).is_file()}
 (out/'source.json').write_text(json.dumps({'head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip(),'files':sources},indent=2)+'\n')
 (out/'inputs.json').write_text(json.dumps({'command':command,'inputs':inputs,'configuration':conf.read_text(),'bundle_sha256':sha(bundle),'hardware_actions':0,'fake_gpu_acceptance':False},indent=2)+'\n')
 timed_out=False
 with (out/'serial.log').open('w') as log:
  try:code=subprocess.run(command,cwd=REPO,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,timeout=25).returncode
  except subprocess.TimeoutExpired:code=-1;timed_out=True
 text=(out/'serial.log').read_text();required=['servo-authority: final renderer peer closure before child exit PASS','servo-supervisor: startup denied AccessDenied','servo-supervisor: startup denied InvalidArgs','servo-authority: one CONNECT and restricted renderer transport PASS (CPU only)','servo-authority: supervised child has only renderer, RO asset and private controls PASS','servo-supervisor: child exit=0 faults=0 failure=None','all checks passed','aarch64: shutdown (success)']
 required += ['servo-authority: final window peer closure before child exit PASS','servo-authority: font and CA snapshots are bounded, RO and non-duplicable PASS']
 checks={v:v in text for v in required};checks['eleven rejected launches']=text.count('oscar-servo-window-cohort exited with Ok(1)')==11;checks['one successful launch']=text.count('oscar-servo-window-cohort exited with Ok(0)')==1
 unchanged=all(sha(REPO/n)==h for n,h in sources.items());passed=code==0 and not timed_out and all(checks.values()) and unchanged and not any(v in text for v in ['panicked at','panic on cpu','checks FAILED'])
 (out/'result.json').write_text(json.dumps({'passed':passed,'status':code,'timed_out':timed_out,'checks':checks,'source_unchanged':unchanged,'hardware_actions':0,'scope':'Actual native init/syscalls/handles/fault route; CPU mock CONNECT transport is not GPU admission or rendering.'},indent=2)+'\n');print('authority controls passed:',passed);raise SystemExit(not passed)
if __name__=='__main__':main()
