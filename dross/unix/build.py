#!/usr/bin/env python3
"""Build pinned upstream tools and an isolated native Unix-server image."""
from pathlib import Path
import subprocess, os, hashlib, urllib.request, tarfile, shutil, re, json, argparse
from architecture import ARCHITECTURES
here=Path(__file__).resolve().parent;dross=here.parent
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--arch', choices=ARCHITECTURES, default='x86_64')
args=parser.parse_args();arch=ARCHITECTURES[args.arch]
# Give the C builds the same job budget as Cargo, including its negative CPU offset.
cpu=os.cpu_count() or 2
jobs=int(os.getenv('CARGO_BUILD_JOBS',str(min(cpu,8))))
if jobs == 0:parser.error('CARGO_BUILD_JOBS must not be zero')
if jobs < 0:jobs=max(1,cpu+jobs)
out=arch.output(here);cache=out/'vendor-cache';sources=out/'src'
os.environ['DROSS_LINUX_ARCH']=arch.name
out.mkdir(parents=True,exist_ok=True);cache.mkdir(exist_ok=True);sources.mkdir(exist_ok=True)
for tool in ['cargo','zig','make','cc','ssh-keygen']:
 if not shutil.which(tool):raise SystemExit(f'Required tool not found: {tool}')
packages=[('busybox','1.37.0','https://busybox.net/downloads/busybox-1.37.0.tar.bz2','3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4'),
 ('dropbear','2026.94','https://dropbear.nl/mirror/releases/dropbear-2026.94.tar.bz2','e098034a843699200c8c977a991fff73159735bf795d5f72ef672c41a6b1ae81')]
def run(args,cwd=here,env=None,log=None,input=None):
 print('+',' '.join(map(str,args)),flush=True)
 if log:
  with open(out/log,'w') as f:subprocess.run(list(map(str,args)),cwd=cwd,env=env,stdout=f,stderr=subprocess.STDOUT,input=input,text=isinstance(input,str),check=True)
 else:subprocess.run(list(map(str,args)),cwd=cwd,env=env,check=True)
# Alpine's minirootfs: musl's dynamic linker and Alpine's dynamically linked BusyBox, which stage.py copies out as
# guest data (never run on the host). Where Alpine's programs are for a newer CPU (architecture.py), the musl release
# Alpine has, as source, for the dynamic linker built below.
libc=('alpine-minirootfs','3.24.3',f'https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/{arch.name}/alpine-minirootfs-3.24.3-{arch.name}.tar.gz',arch.alpine_sha256)
if not arch.alpine_sha256:libc=('musl','1.2.6','https://musl.libc.org/releases/musl-1.2.6.tar.gz','d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a')
def fetch(url,sha):
 archive=cache/url.rsplit('/',1)[1]
 if not archive.exists():
  temporary=archive.with_suffix('.download');urllib.request.urlretrieve(url,temporary);temporary.replace(archive)
 if hashlib.sha256(archive.read_bytes()).hexdigest()!=sha:raise SystemExit(f'Checksum mismatch: {archive}')
fetch(*libc[2:])
for source,name in [('probe/main.c','unix-probe'),('probe/sigwait.c','sigwait-check'),('probe/teardown.c','teardown-check'),('probe/initctl.c','initctl'),('../linux/abi-test.c','linux-abi')]:
 run([here/'cc','-O2','-static',here/source,'-o',out/name])
run(['zig','cc',*arch.zig,'-O2','-shared','-fPIC',dross/'linux/dyntest/lib.c','-o',out/'libdrosstest.so'])
run(['zig','build-exe',*arch.zig,'-dynamic','-lc','-O','ReleaseSmall',dross/'linux/dyntest/main.c',f'-femit-bin={out}/dyntest'])
if not arch.alpine_sha256:
 # musl's dynamic linker: configured and compiled as musl's Makefile has it, and linked by musl-loader.mk.
 source=sources/'musl-1.2.6'
 if not source.exists():
  with tarfile.open(cache/'musl-1.2.6.tar.gz') as tar:tar.extractall(sources,filter='data')
 env=os.environ.copy();env['CC']=str(here/'cc')
 run(['./configure',f'--target={arch.name}-linux-musl','--disable-static'],source,env,log='musl-config.log')
 run(['make',f'-j{jobs}','-f','Makefile','-f',here/'musl-loader.mk',f'LOADER={out/arch.loader}','ZIG_TARGET='+' '.join(arch.zig),out/arch.loader],source,log='musl-build.log')

# Go, for linux/gocheck, which checks what Go programs need of the Linux interface. Nothing else here uses it.
if arch.name == 'x86_64':
 GO={('Linux','x86_64'):('linux-amd64','65efbc80fdc1fa2cd2631cad5b481777a68e8725f34e89f50fc6ac714e379b40'),
     ('Darwin','arm64'):('darwin-arm64','dd3908cf20959d798c1e06ebe5b72213f0505ce01373b40ce3110975a6cd99c2')}
 host=GO[(os.uname().sysname,os.uname().machine)]
 goarchive=f'go1.27.3.{host[0]}.tar.gz';fetch(f'https://go.dev/dl/{goarchive}',host[1])
 goroot=out/'go-1.27.3'
 if not (goroot/'go/bin/go').exists():
  goroot.mkdir(exist_ok=True)
  with tarfile.open(cache/goarchive) as tar:tar.extractall(goroot,filter='data')
 goenv=os.environ.copy();goenv.update(GOOS='linux',GOARCH='amd64',CGO_ENABLED='0',GOTOOLCHAIN='local',GOPATH=str(out/'gopath'),GOCACHE=str(out/'gocache'),GOFLAGS='-trimpath')
 run([goroot/'go/bin/go','build','-o',out/'gocheck','.'],dross/'linux/gocheck',goenv,log='gocheck-build.log')
for name,version,url,sha in packages:
 archive=cache/f'{name}-{version}.tar.bz2';fetch(url,sha)
 source=sources/f'{name}-{version}'
 if not source.exists():
  with tarfile.open(archive) as tar:tar.extractall(sources,filter='data')
source=sources/'busybox-1.37.0'
# `reboot MODE` restarts with MODE as Linux's RESTART2 argument, as systemd's reboot does (`reboot bootloader`);
# BusyBox's own reboot takes no argument and would restart as usual.
halt=source/'init/halt.c';text=halt.read_text()
if 'LINUX_REBOOT_CMD_RESTART2' not in text:
 for old,new in [('//usage:#define reboot_trivial_usage\n//usage:       "[-d DELAY] [-nf]"','//usage:#define reboot_trivial_usage\n//usage:       "[-d DELAY] [-nf] [MODE]"'),
  ('#include "reboot.h"\n','#include "reboot.h"\n#include <sys/syscall.h>\n#define LINUX_REBOOT_CMD_RESTART2 0xa1b2c3d4\n'),
  ('\tflags = getopt32(argv, "d:+nfwi", &delay);\n','\tflags = getopt32(argv, "d:+nfwi", &delay);\n'
   '\tif (which == 2 && argv[optind]) {\n\t\tsleep(delay);\n\t\tif (!(flags & 2))\n\t\t\tsync();\n'
   '\t\tsyscall(SYS_reboot, 0xfee1dead, 672274793, LINUX_REBOOT_CMD_RESTART2, argv[optind]);\n'
   '\t\tbb_perror_nomsg_and_die();\n\t}\n')]:
  if text.count(old)!=1:raise SystemExit(f'BusyBox halt.c changed: {old!r}')
  text=text.replace(old,new)
 halt.write_text(text)
(source/'allno.config').unlink(missing_ok=True)
run(['make','allnoconfig','HOSTCC=cc'],source,log='busybox-config-base.log')
config=(source/'.config').read_text()
lines=(here/'busybox.config').read_text().splitlines()
# What a 64-bit long gives the other architectures: file offsets as wide as musl's are everywhere, and expr's numbers.
if arch.bits == 32:lines+=['CONFIG_LFS=y','CONFIG_EXPR_MATH_SUPPORT_64=y']
for line in lines:
 if '=' not in line:continue
 key,value=line.split('=',1);pattern=re.compile(r'^(?:'+key+r'=.*|# '+key+r' is not set)$',re.M)
 if pattern.search(config):config=pattern.sub(line,config)
for key in ['CONFIG_SH_IS_NONE','CONFIG_BASH_IS_ASH','CONFIG_BASH_IS_HUSH']:
 config=re.sub(r'^'+key+r'=y$','# '+key+' is not set',config,flags=re.M)
(source/'.config').write_text(config)
run(['make','oldconfig','HOSTCC=cc'],source,log='busybox-config.log',input='\n'*10000)
run(['make',f'-j{jobs}','HOSTCC=cc',f'CC={here}/cc',f'ARCH={arch.name}','AR=zig ar','SKIP_STRIP=y'],source,log='busybox-build.log')
run(['make','busybox.links','HOSTCC=cc',f'CC={here}/cc',f'ARCH={arch.name}'],source,log='busybox-links.log')
source=sources/'dropbear-2026.94';shutil.copy2(here/'dropbear-localoptions.h',source/'localoptions.h')
env=os.environ.copy();env.update(CC=str(here/'cc'),AR='zig ar',RANLIB='zig ar s')
run(['./configure',f'--host={arch.name}-linux-musl','--disable-zlib','--disable-syslog','--disable-lastlog','--disable-utmp','--disable-utmpx','--disable-wtmp','--disable-wtmpx','--enable-static'],source,env,log='dropbear-config.log')
run(['make',f'-j{jobs}','PROGRAMS=dropbear dropbearkey dropbearconvert dbclient','AR=zig ar','RANLIB=zig ar s'],source,env,log='dropbear-build.log')
env=os.environ.copy();env['CARGO_TARGET_DIR']=str(out/'kernel')
# Cargo builds for this tree's own target specifications only where it allows what is not yet stable.
if arch.target_specs:env['RUSTC_BOOTSTRAP']='1'
if arch.name == 'riscv64':
 run(['cargo','build','--locked','-p','init','--target',arch.native,'--release'],dross,env)
 env['DROSS_RV_INIT']=str(out/'kernel'/arch.native/'release/init')
if arch.name == 'aarch64':
 run(['cargo','build','--locked','-p','init','--target',arch.native,'--release'],dross,env)
 env['DROSS_A64_INIT']=str(out/'kernel'/arch.native/'release/init')
 run(['cargo','build','--locked','-p','dross','--target',arch.kernel,'--release'],dross,env)
if arch.name == 'i586':
 run(['cargo','build','--locked','-p','dross',*arch.cargo_target(arch.kernel),'--release'],dross,env)
run(['cargo','build','--locked']+([] if arch.kernel_target else ['-p','dross'])+['-p','pcid','-p','dross-serviced','-p','dross-unixd',*arch.cargo_target(arch.native),'--release'],dross,env)
if arch.name == 'x86_64':
 run(['cargo','build','--locked','-p','dross-boot','--target','x86_64-unknown-uefi','--release'],dross,env)
env['CARGO_TARGET_DIR']=str(out/'native')
run(['cargo','build','--locked','--manifest-path',here/'Cargo.toml','-p','unix-init','-p','unix-nic',*arch.cargo_target(arch.native),'--release'],dross,env)
run(['python3',dross/'netstack3/build-netd.py','--arch',arch.name])
key=arch.linux.upper().replace('-','_')
env[f'CARGO_TARGET_{key}_LINKER']='rust-lld';env[f'CARGO_TARGET_{key}_RUSTFLAGS']='-C link-self-contained=yes'
if arch.name != 'x86_64': env[f'CARGO_TARGET_{key}_RUSTFLAGS']+=' -C target-feature=+crt-static'
run(['cargo','build','--locked','--manifest-path',here/'Cargo.toml','-p','unix-terminal-bridge','-p','oscar-native-run','--target',arch.linux,'--release'],dross,env)
for name in ['test-hostkey','test-client','test-stranger']:
 if not (out/name).exists():run(['ssh-keygen','-q','-t','ed25519','-N','','-C','oscar-test','-f',out/name])
zig_env=subprocess.check_output(['zig','env'],text=True)
try:
 zig_lib=json.loads(zig_env)['lib_dir']
except json.JSONDecodeError:
 # Zig 0.15 switched from JSON to ZON. Only read the library directory.
 match=re.search(r'^\s*\.lib_dir\s*=\s*("(?:[^"\\]|\\.)*"),?\s*$',zig_env,re.M)
 if not match:raise SystemExit('zig env did not report lib_dir')
 zig_lib=json.loads(match[1])
(out/'musl-COPYRIGHT').write_bytes((Path(zig_lib)/'libc/musl/COPYRIGHT').read_bytes())
manifest={'architecture':arch.name,'native_target':arch.native,'linux_target':arch.linux,'packages':[{'name':name,'version':version,'url':url,'sha256':sha}for name,version,url,sha in packages+[libc]]}
(out/'build-manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
run(['python3',here/'stage.py','--arch',arch.name])
