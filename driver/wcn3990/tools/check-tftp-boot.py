#!/usr/bin/env python3
"""Run the actual registered executor with real OEM bytes and modeled peer effects."""
from pathlib import Path
import argparse,json,subprocess,os
p=argparse.ArgumentParser();p.add_argument('--asset',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
(out/'Cargo.toml').write_text('[package]\nname="firmware-discovery-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nprotocol={package="wcn3990",path='+json.dumps(str(root/'driver/wcn3990'))+'}\n[lib]\npath="lib.rs"\n')
s='#![no_std]\nextern crate alloc;pub use protocol::*;\n#[cfg(test)]extern crate std;\n'
for name in ['tftp_boot_tests','rfs_request_tests']:
 s+='#[cfg(test)]#[path='+json.dumps(str(root/'driver/wcn3990/fixtures'/(name+'.rs')))+']mod '+name+';\n'
(out/'lib.rs').write_text(s)
env=dict(os.environ);env['OEM_WLANMDSP']=str(a.asset.resolve())
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,env=env)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target','aarch64-unknown-none-softfloat','--target-dir',str(out/'a64')],check=True)
print('Actual registered OEM asset/Endpoint/Router/locator/TFTP executor. Only FIFO/peer effects modeled; no hardware or remote readiness claim.')
