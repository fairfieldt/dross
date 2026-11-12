#!/usr/bin/env python3
"""Run actual new executor with real OEM bytes and modeled remote protocol effects."""
from pathlib import Path
import argparse,json,subprocess,os
p=argparse.ArgumentParser();p.add_argument('--asset',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
(out/'Cargo.toml').write_text('[package]\nname="firmware-discovery-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nprotocol={package="wcn3990",path='+json.dumps(str(root/'driver/wcn3990'))+'}\nsha2={version="=0.10.9",default-features=false}\n[lib]\npath="lib.rs"\n')
# Only add the proposed private child declaration; actual parent behavior is
# unchanged. This is an unapplied integration harness, never a production shim.
source=(root/'driver/wcn3990/src/discovery.rs').read_text();source+='\n#[path='+json.dumps(str(root/'driver/wcn3990/src/discovery_tftp.rs'))+']pub mod firmware;\n';(out/'discovery.rs').write_text(source)
s='#![no_std]\nextern crate alloc;pub use protocol::*;\n'
for name in ['tftp','wlan_asset']:s+='#[path='+json.dumps(str(root/'driver/wcn3990/src'/(name+'.rs')))+']pub mod '+name+';\n'
s+='#[path="discovery.rs"]pub mod discovery;\n#[cfg(test)]extern crate std;\n#[cfg(test)]#[path='+json.dumps(str(root/'driver/wcn3990/fixtures/tftp_boot_tests.rs'))+']mod tests;\n';(out/'lib.rs').write_text(s)
env=dict(os.environ);env['OEM_WLANMDSP']=str(a.asset.resolve());subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,env=env)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target','aarch64-unknown-none-softfloat','--target-dir',str(out/'a64')],check=True)
print('Actual OEM bytes/SHA owner, Endpoint/Router/TFTP executor run. Wire/FIFO/peer are instrumented. No hardware/firmware-ready claim.')
