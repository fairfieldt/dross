#!/usr/bin/env python3
"""Exercise the actual single AOP broker and power-only adapter on CPU models.

Actual native transport/guard providers are never installed. The retained guard
decisions, Device I/O and RSC response registers are synthetic. Real broker,
adapter, parser, RPMh transfer and ledger code execute unchanged.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--dtb', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
kernel = root / 'dross/kernel/src/platform/aarch64'
power = (kernel / 'qcom_power.rs').read_text()
match = re.search(r'pub unsafe trait OperationGuard: Send \{.*?\n\}', power, re.S)
assert match
trait = match[0]
paging = (root/'dross/kernel/src/arch/aarch64/paging_mss.rs').read_text()
admission = paging[paging.index('#[derive(Clone, Copy, Debug, Eq, PartialEq)]'):paging.index('/// # Safety')]
source = '''#![allow(dead_code)]
#![cfg(test)]
extern crate alloc;
#[macro_export]macro_rules! println {($($args:tt)*)=>{std::println!($($args)*)};}
mod time {static CLOCK:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
pub fn now_ns()->u64{CLOCK.fetch_add(1000,core::sync::atomic::Ordering::AcqRel)}}
mod qcom_power {use dross_abi::Error;
'''+trait+'\n}\n'
source += 'mod mem {pub fn map_mmio(_:u64,_:u64)->u64{panic!("native MMIO prohibited in CPU model")}}\nmod paging{pub mod mss{use dross_abi::Error;\n'+admission+'\n}}\n'
for name in ['qcom_mss_io','qcom_aop','qcom_adsp_power','qcom_mss_power']:
    source += f'#[path={json.dumps(str(kernel / (name + ".rs")))}]\nmod {name};\n'
(out / 'src').mkdir(exist_ok=True)
(out / 'src/lib.rs').write_text(source)
dependencies = {'qcom-mss':root/'driver/qcom-mss', 'qcom-audio':root/'driver/qcom-audio',
                'qcom-platform':root/'dross/user/qcom-platform', 'dross-abi':root/'dross/abi'}
manifest = '[package]\nname="adsp-power-owner-models"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="0.1.5"\n'
manifest += ''.join(f'{name}={{path={json.dumps(str(path))},default-features=false}}\n' for name,path in dependencies.items())
(out / 'Cargo.toml').write_text(manifest)
env = dict(os.environ, ADSP_TEST_DTB=str(a.dtb.resolve()))
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),
                '--','--test-threads=1'],env=env,check=True,timeout=120)
inputs = [kernel / name for name in ['qcom_aop.rs','qcom_aop_tests.rs','qcom_adsp_power.rs','qcom_mss_io.rs','qcom_mss_power.rs','qcom_power.rs']]
inputs += [root/'driver/qcom-mss/src/qmp.rs',root/'driver/qcom-audio/src/power.rs',a.dtb.resolve()]
record = {'pass':True,'scope':__doc__,'source_sha256':{str(path.relative_to(root)):hashlib.sha256(path.read_bytes()).hexdigest() for path in inputs},
          'actual_guard_trait_sha256':hashlib.sha256(trait.encode()).hexdigest(),
          'hardware_operations':0,'native_provider_installations':0}
(out/'validation.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
