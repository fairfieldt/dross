#!/usr/bin/env python3
"""Boot a finite native network acceptance program in a local QEMU VM. Build first."""
from pathlib import Path
import sys,subprocess,shutil,time
r=Path(__file__).resolve().parents[2];name=sys.argv[1];smp=sys.argv[2] if len(sys.argv)>2 else '1'
if name not in ['ip-link-test','engine-test','dual-stack-test','native-net-test'] or smp not in ['1','4']:raise SystemExit('usage: vm-test.py CASE [1|4]')
out=r/'results/ip-link'/f'{name}-smp{smp}';out.mkdir(parents=True,exist_ok=True)
esp=r/'dross/target/ip-esp';(esp/'EFI/BOOT').mkdir(parents=True,exist_ok=True);(esp/'modules').mkdir(exist_ok=True)
shutil.copy(r/'dross/target/x86_64-unknown-uefi/release/dross-boot.efi',esp/'EFI/BOOT/BOOTX64.EFI');shutil.copy(r/'dross/target/x86_64-unknown-none/release/dross',esp/'dross.elf')
shutil.copy(r/f'dross/netstack3/target/x86_64-unknown-none/release/{name}',esp/'modules/init')
if name=='native-net-test':
 for binary in ['native-net-test','unix-netd']:shutil.copy(r/f'dross/netstack3/target/x86_64-unknown-none/release/{binary}',esp/f'modules/{binary}')
firmware=next((p for p in [Path('/opt/homebrew/share/qemu'),Path('/usr/share/qemu'),Path('/usr/local/share/qemu')] if (p/'edk2-x86_64-code.fd').exists()),None)
if firmware is None:raise SystemExit('EDK2 QEMU firmware required')
shutil.copy(str(firmware/'edk2-i386-vars.fd'),out/'vars.fd')
args=['qemu-system-x86_64','-machine','q35,i8042=off','-accel','tcg,thread=multi','-cpu','IvyBridge,+x2apic','-smp',smp,'-m','2G','-device','intel-iommu,intremap=off','-drive',f'if=pflash,format=raw,readonly=on,file={firmware}/edk2-x86_64-code.fd','-drive',f'if=pflash,format=raw,file={out}/vars.fd','-drive',f'format=raw,file=fat:rw:{esp}','-serial',f'file:{out}/qemu.log','-display','none','-no-reboot','-net','none']
(out/'command.txt').write_text(' '.join(args))
(out/'qemu.log').write_text('')
with (out/'stderr.log').open('w') as err:
 p=subprocess.Popen(args,stdout=err,stderr=err)
 try:
  deadline=time.monotonic()+180
  while time.monotonic()<deadline:
   log=(out/'qemu.log').read_text(errors='replace') if (out/'qemu.log').exists() else ''
   if 'native-net-test: OIPL ALL PASSED' in log or f'{name}: ALL PASSED' in log or (name=='dual-stack-test' and 'dual-stack-test: PASS UDP' in log) or (name=='engine-test' and 'engine-test: PASS' in log): print(log[-3500:]);sys.exit(0)
   if ': FAILED' in log or 'panicked at' in log or p.poll() is not None:print(log[-4000:]);sys.exit(1)
   time.sleep(.25)
  print(log[-4000:]);sys.exit(2)
 finally:p.terminate();p.wait(timeout=10)
