#!/usr/bin/env python3
"""Fresh actual-linked source/artifact capture for fixed NV/seal/MSS/RFSA/WLFW start-up; no phone commands."""
import argparse,hashlib,json,os,shlex,shutil,subprocess,time
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);p.add_argument('--record',type=Path,required=True)
for name in ['mba','bundle','wlan','stock','mainline']:p.add_argument('--'+name,type=Path,required=True)
# Directory of the vendor bdwlan.* files named in driver/wcn3990/BOARD-DATA.json.
p.add_argument('--board-dir',type=Path,required=True)
# A GPS image: after discovery, the location service's exchange for N s (1-25)
# instead of WLAN start; modem serve steps may pet for N+2 s, which keeps the
# worst case (a hang at the last pet, then the 18 s bite) under 60 s from modem
# start. Absent: the Wi-Fi gate image, unchanged.
p.add_argument('--gps-seconds',type=int)
# With --gps-seconds: inject UTC as pack time plus uptime, with this uncertainty.
# The image must then be booted within that long of the build.
p.add_argument('--gps-time-unc-seconds',type=int)
# The kernel log over USB (dwc3d's CDC-ACM console, 1209:0002) for a phone with no camera on it. dwc3d gets no UFS
# grants: the checker installs the Apps/UFS domain, dwc3d waits for it and puts its bank beside it, and the checker
# keeps the domain (%hold-until-ms) until the console closes at 13 s, before the probe watchdog's 15 s bark.
p.add_argument('--usb-console',action='store_true')
a=p.parse_args()
if a.gps_seconds is not None and not 1<=a.gps_seconds<=25:p.error('--gps-seconds must be 1-25')
if a.gps_time_unc_seconds is not None and(a.gps_seconds is None or not 1<=a.gps_time_unc_seconds<=86400):p.error('--gps-time-unc-seconds needs --gps-seconds and 1-86400')
r=Path(__file__).resolve().parents[3];out=a.out.resolve();record=a.record.resolve()
if out.exists()or record.exists():raise SystemExit('Fresh output/record required; never replace accepted artifacts')
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
def describe(p):
 try:name=str(p.relative_to(r))
 except ValueError:name=str(p)
 return {'path':name,'bytes':p.stat().st_size,'sha256':sha(p)}
def deps(base):
 rows=set()
 for d in base.rglob('*.d'):
  for line in d.read_text().replace('\\\n','').splitlines():
   if ': 'not in line or line.startswith('#'):continue
   for token in shlex.split(line.split(': ',1)[1]):
    f=Path(token);f=f if f.is_absolute()else r/'dross'/f
    if f.is_file():rows.add(f.resolve())
 return rows
# crates.io sources are pinned by the Cargo.lock checksums recorded under metadata, not repository source.
registry=Path(os.environ.get('CARGO_HOME',Path.home()/'.cargo')).resolve()/'registry'
def source(p):return not(any(p.is_relative_to(r/b)for b in ['target','dross/target','driver/target'])or p.is_relative_to(registry))
possible=set()
for base in [r/'dross',r/'driver']:
 for directory,ds,names in os.walk(base):
  ds[:]=[d for d in ds if d not in ['target','.git','vendor','node_modules']]
  for name in names:
   f=Path(directory)/name
   if f.suffix in ['.rs','.S','.s','.ld','.toml','.lock','.py','.c','.h','.json','.txt','.conf']:possible.add(f.resolve())
possible.update(f for f in deps(r/'target/phone-wifi/rfsa-native/cargo')if source(f))
metadata=set()
for f in possible:
 for parent in f.parents:
  if(parent/'Cargo.toml').is_file():metadata.add((parent/'Cargo.toml').resolve());break
for f in [r/'dross/Cargo.lock',r/'driver/Cargo.lock',r/'dross/.cargo/config.toml',r/'.cargo/config.toml',Path.home()/'.cargo/config.toml']:
 if f.is_file():metadata.add(f.resolve())
helpers={r/n for n in ['dross/phone/build_enchilada.py','dross/phone/enchilada_dtb.py','dross/phone/fdt.py','dross/phone/mkboot.py','dross/phone/abl_sim.py','dross/aarch64/image.py','dross/rv64/module.py','dross/rv64/pack.py']};metadata.update(helpers);metadata.add(Path(__file__).resolve());possible.update(metadata)
board_manifest=json.loads((r/'driver/wcn3990/BOARD-DATA.json').read_text())
before={f:describe(f)for f in possible};inputs={k:getattr(a,k).resolve()for k in ['mba','bundle','wlan','stock','mainline']}
for row in board_manifest['files']:inputs['board/'+row['file']]=(a.board_dir/row['file']).resolve()
input_before={k:describe(f)for k,f in inputs.items()};out.mkdir(parents=True)
# These three inputs are official public firmware, not the private NV snapshot.
for key,name in [('mba','mba.mbn'),('bundle','modem.bundle'),('wlan','wlanmdsp.mbn'),('stock','stock-input.dtb'),('mainline','mainline-input.dtb')]:shutil.copyfile(inputs[key],out/name)
args=['@resource/qcom-rmtfs-publisher=resource/qcom-rmtfs-publisher','%qcom-rmtfs-publisher-schema=$qcom-rmtfs-publisher-schema','%qcom-rmtfs-snapshot-bytes=$qcom-rmtfs-snapshot-bytes','@resource/qcom-ufs-power=resource/qcom-ufs-power','@resource/qcom-ufs-regs=resource/qcom-ufs-regs','@resource/qcom-ufs-dma=resource/qcom-ufs-dma','%qcom-ufs-dma-group=$qcom-ufs-dma-group','%qcom-ufs-dma-granule=$qcom-ufs-dma-granule','@resource/qcom-mss-power=resource/qcom-mss-power','@resource/qcom-mss-start=resource/qcom-mss-start','@resource/qcom-wlfw-discovery=resource/qcom-wlfw-discovery','@module/mba=firmware/mba','@module/modem=firmware/modem-bundle','@module/wlan=firmware/wlanmdsp','@module/bdwlan=firmware/bdwlan']
gps=[] if a.gps_seconds is None else ['%gps-serve-ms='+str(a.gps_seconds*1000)]
if a.gps_time_unc_seconds is not None:gps+=['%gps-epoch-s=$boot-epoch','%gps-time-unc-ms='+str(a.gps_time_unc_seconds*1000)]
if a.usb_console:
 if a.gps_seconds is not None:p.error('--usb-console is for the Wi-Fi gate, whose console closes at 13 s')
 usb=['@usbdone=done','@resource/qcom-usb-power=resource/qcom-usb-power','@resource/qcom-usb-dma=resource/qcom-usb-dma','%qcom-usb-dma-group=$qcom-usb-dma-group','@resource/qcom-usb-core=resource/qcom-usb-core','@resource/qcom-usb-qscratch=resource/qcom-usb-qscratch','@resource/qcom-usb-phy=resource/qcom-usb-phy','%qcom-usb-phy-seq=$qcom-usb-phy-seq','@resource/system=resource/system','%usb-until-ms=13000']
 (out/'input.conf').write_text('channel usbdone\ncheck-timeout 25000\nnative dwc3d '+' '.join(usb)+'\nnative-check rfsa 0 '+' '.join(args+['%hold-until-ms=13000'])+'\nwait usbdone 14000\nsleep 300\nreboot\n')
else:(out/'input.conf').write_text(('check-timeout 25000' if a.gps_seconds is None else 'check-timeout 45000')+'\nnative-check rfsa 0 '+' '.join(args+gps)+'\nsleep 5000\nreboot\n')
env=dict(os.environ,CARGO_NET_OFFLINE='true',CARGO_TARGET_DIR=str(out/'cargo'));commands=[];began=time.time_ns()
with(out/'build.log').open('w')as log:
 def run(cmd):commands.append(cmd);subprocess.run(cmd,cwd=r/'dross',env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
 run(['cargo','build','--locked','--release','--target','aarch64-unknown-none','-p','ufsd','--features','native','--bin','ufsd-sdm845-rmtfs-wlfw-check'])
 run(['python3',str(r/'driver/wcn3990/tools/pack-board-data.py'),'--source',str(a.board_dir.resolve()),'--out',str(out/'bdwlan.bundle')])
 run(['python3','rv64/module.py',str(out/'cargo/aarch64-unknown-none/release/ufsd-sdm845-rmtfs-wlfw-check'),str(out/'rfsa-check.elf')])
 usb=[]
 if a.usb_console:
  run(['cargo','build','--locked','--release','--target','aarch64-unknown-none','-p','dwc3d','--features','native','--bin','dwc3d'])
  run(['python3','rv64/module.py',str(out/'cargo/aarch64-unknown-none/release/dwc3d'),str(out/'dwc3d.elf')])
  usb=['--module','dwc3d='+str(out/'dwc3d.elf')]
 run(['python3','phone/build_enchilada.py','--stock-dtb',str(out/'stock-input.dtb'),'--mainline-dtb',str(out/'mainline-input.dtb'),'--out',str(out),'--config',str(out/'input.conf'),'--module','rfsa='+str(out/'rfsa-check.elf'),'--module','mba='+str(out/'mba.mbn'),'--module','modem='+str(out/'modem.bundle'),'--module','wlan='+str(out/'wlanmdsp.mbn'),'--module','bdwlan='+str(out/'bdwlan.bundle'),'--probe-watchdog']+usb+([] if a.gps_seconds is None else ['--modem-session-seconds',str(a.gps_seconds+2)]))
shutil.copyfile(out/'cargo/aarch64-unknown-none-softfloat/release/dross',out/'kernel.elf')
import sys;sys.path.insert(0,str(r/'dross/phone'));import enchilada_dtb,fdt
board=enchilada_dtb.board(fdt.parse((out/'mainline-input.dtb').read_bytes()))
graphs={};unknown=[];changed=[]
for label,base in [('kernel',out/'cargo/aarch64-unknown-none-softfloat'),('init-checker',out/'cargo/aarch64-unknown-none'),('build',out/'cargo/release')]:
 rows=[]
 for f in sorted(deps(base)):
  if not source(f):continue
  row=describe(f);rows.append(row)
  if f not in before:unknown.append(row)
  elif row!=before[f]:changed.append(row)
 graphs[label]=rows
for f in metadata:
 if describe(f)!=before[f]:changed.append(describe(f))
for k,f in inputs.items():
 if describe(f)!=input_before[k]:changed.append(describe(f))
artifacts={n:describe(out/n)for n in ['kernel.elf','dross.Image','init.elf',f'dross-{board}.dtb','rfsa-check.elf','input.conf','init.conf','mba.mbn','modem.bundle','wlanmdsp.mbn','bdwlan.bundle','native.bundle',f'dross-{board}.img','build.log']+(['dwc3d.elf'] if a.usb_console else [])}
x={'board':board,'usb_console':a.usb_console,'pass_all_linked_inputs_unchanged':not(unknown or changed),'time_started_ns':began,'time_finished_ns':time.time_ns(),'base_commit':subprocess.check_output(['git','rev-parse','HEAD'],cwd=r,text=True).strip(),'commands':commands,'cwd':'dross','toolchain':subprocess.check_output(['rustc','-vV'],text=True),'graphs':graphs,'metadata':[before[f]for f in sorted(metadata)],'inputs':input_before,'artifacts':artifacts,'unknown_source_inputs':unknown,'changed_source_inputs':changed,'scope':'Actual combined trusted readonly NV snapshot/seal→sameProcessMSS→mandatory backing/realRMTFS+RFSA discovery, then WLFW start-up to FW_READY (ath10k order, MSA SCM assignment, vendor board data), WLAN rails/RF_CLK2 RPMh votes, WLAN_CFG and mission mode, then read-only CE/SMMU stream checks, in one 6-10 s window; independent18s bite. No physical device operation.','trust':'User publisher attests source content; private copies thereafter independent of UFS controller state. First candidate deliberately leaves UFS stopped. No physical NV writes/payload or digest output.','limits':'Source-stable native build and software models only. RFSA secure sharing/genuine services/WLFW45 remain hardware-unqualified until root runs and inspects evidence. Standard SCM context uses source-qualified preemptible CAS custody, not a live recovery guarantee.'}
record.parent.mkdir(parents=True,exist_ok=True);record.write_text(json.dumps(x,indent=2)+'\n');print(json.dumps({'record':str(record),'pass':x['pass_all_linked_inputs_unchanged'],'graphs':{k:len(v)for k,v in graphs.items()},'unknown':len(unknown),'changed':len(changed),'kernel':artifacts['kernel.elf'],'checker':artifacts['rfsa-check.elf'],'image':artifacts[f'dross-{board}.img']},indent=2))
if unknown or changed:raise SystemExit('Linked source proof refused; do not pack')
