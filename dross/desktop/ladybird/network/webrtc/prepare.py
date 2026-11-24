#!/usr/bin/env python3
"""Prepare original WebRTC service and authenticated native async-I/O dependencies."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BROWSER = ROOT.parent/'browser'
SDK = ROOT.parents[1]/'toolchain'
OUT = ROOT/'target/webrtc-deps'

def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value

def install(source):
    """Only the two WebRTC source crates change; all protocol/engine code stays upstream."""
    pristine = module('ladybird_upstream_webrtc', ROOT/'prepare.py').prepare()
    for relative in ['Libraries/LibWebRTC/Rust', 'Services/WebRTCClient']:
        shutil.copytree(pristine/relative, source/relative, dirs_exist_ok=True)
        manifest = source/relative/'Cargo.toml'
        text = manifest.read_text().replace('crate-type = ["staticlib"]', 'crate-type = ["staticlib", "rlib"]')
        text = text.replace('[package]\n', '[package]\nworkspace = '+json.dumps(os.path.relpath(source, manifest.parent))+'\n', 1)
        manifest.write_text(text)
    path = source/'Libraries/LibWebRTC/Rust/src/ipc.rs'
    text = path.read_text().replace('use anyhow::{Result, anyhow};', 'use anyhow::{Result, anyhow};\n#[cfg(target_os = "dross")]\npub use libipc_rust::transport_native::{ReceivedMessage, TransportNative as Transport};')
    path.write_text(text)
    path = source/'Services/WebRTCClient/src/lib.rs'
    text = path.read_text()
    text += '''
#[cfg(target_os = "dross")]
fn take_over_transport(_: &str) -> Result<Transport> {
    unsafe extern "C" { fn ladybird_dross_take_startup_transport() -> i64; }
    let raw = unsafe { ladybird_dross_take_startup_transport() };
    if raw < 0 { anyhow::bail!("native control channel was not delegated"); }
    // The native startup slot transfers the uniquely owned endpoint once.
    Ok(unsafe { Transport::adopt_raw(raw as u32) }?)
}
'''
    path.write_text(text)

def dependencies():
    upstream = module('ladybird_webrtc_upstream', ROOT/'prepare.py').prepare()
    packages = tomllib.loads((upstream/'Cargo.lock').read_text())['package']
    helpers = module('ladybird_webrtc_dependencies', ROOT/'dependencies.py')
    records = {}
    for name, version in [('mio', '1.2.4'), ('tokio', '1.54.1'), ('socket2', '0.6.5'), ('webrtc-mdns', '0.17.3')]:
        package = next(p for p in packages if p['name'] == name and p['version'] == version)
        archive = helpers.fetch(f'https://static.crates.io/crates/{name}/{name}-{version}.crate', OUT/'archives'/f'{name}-{version}.crate', package['checksum'])
        destination = OUT/f'{name}-{version}'
        with tempfile.TemporaryDirectory(dir=OUT) as temporary:
            staging = Path(temporary)/'source'
            helpers.unpack(archive, staging, f'{name}-{version}/')
            patches = sorted((BROWSER/'engine/patches'/name).glob('*.patch'))
            for patch in patches:
                subprocess.run(['patch','--batch','-p1','-i',str(patch)],cwd=staging,check=True)
            adapter = BROWSER/'engine/network'/name
            if adapter.exists():shutil.copytree(adapter,staging/'src/sys/dross',dirs_exist_ok=True)
            manifest = staging/'Cargo.toml'
            text = manifest.read_text()
            text = text.replace('path = "../../../../../user/rt"', 'path = '+json.dumps(str(SDK.parent/'user/rt')))
            if name == 'webrtc-mdns':
                # Native Tokio already uses this exact upstream-locked Socket2.
                # Select its native implementation instead of the older Unix-only copy.
                text = text.replace('[dependencies.socket2]', '[target.\'cfg(not(target_os = "dross"))\'.dependencies.socket2]')
                text += '\n[target.\'cfg(target_os = "dross")\'.dependencies.socket2]\nversion = "=0.6.5"\nfeatures = ["all"]\n'
            manifest.write_text(text)
            helpers.publish_tree(staging,destination)
        records[name] = {'version':version,'checksum':package['checksum'],'path':str(destination),
            'patches':{str(p.relative_to(BROWSER)):hashlib.sha256(p.read_bytes()).hexdigest()for p in patches},
            'files':{str(p.relative_to(destination)):hashlib.sha256(p.read_bytes()).hexdigest()for p in sorted(destination.rglob('*'))if p.is_file()}}
    (OUT/'sources.json').write_text(json.dumps(records,indent=2)+'\n')

if __name__ == '__main__':
    dependencies()
    install(ROOT/'target/runtime-js/source')
