#!/usr/bin/env python3
"""Test the production peer's real hosted bootstrap and page-rights refusal. No devices or audio."""
import argparse, os, subprocess, sys
from pathlib import Path
root=Path(__file__).resolve().parents[2]
sys.path[:0]=[str(root/'rv64')]
import pack, module
p=argparse.ArgumentParser(description=__doc__);p.add_argument('build',type=Path);p.add_argument('log',type=Path);a=p.parse_args()
b=a.build.resolve();assert b.is_relative_to(root.parent/'target');src=b/'native.bundle';m=pack.unpack(src.read_bytes());mods={k:m[k] for k in ('init','unixd','rootfs.tar','oscar-wake-peer','boot-epoch')};mods['entropy.seed']=os.urandom(32)
subprocess.run(['cargo','build','--release','--locked','--manifest-path','phone/wake-replay/peer-fixture/Cargo.toml','--target','aarch64-unknown-none','--target-dir',b/'cargo'],cwd=root,check=True)
mods['peer-fixture']=module.compact((b/'cargo/aarch64-unknown-none/release/wake-peer-fixture').read_bytes());mods['init.conf']=b'channel peer\nstart oscar-wake-peer @peer=bottom-source\nnative-check peer-fixture 0 @peer=fixture\nreboot\n';bundle=b/'peer-vm.bundle';bundle.write_bytes(pack.encode(mods.items()))
try:
 with a.log.open('x') as f: subprocess.run(['qemu-system-aarch64','-nodefaults','-no-reboot','-machine','virt,gic-version=3','-accel','hvf' if sys.platform=='darwin' else 'kvm','-cpu','host','-smp','4','-m','1G','-kernel',b/'dross.Image','-initrd',bundle,'-audiodev','none,id=audio','-nic','none','-display','none','-serial','stdio'],stdout=f,stderr=subprocess.STDOUT,timeout=40,check=True)
finally:bundle.unlink(missing_ok=True)
s=a.log.read_text(errors='replace');assert all(x in s for x in ('not a read-only period page','transferable page refused','all checks passed','shutdown (success)')),s[-3000:]
