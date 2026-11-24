#!/usr/bin/env python3
"""Build upstream Wasm execution tests as a native Dross executable with embedded fixtures."""
import argparse,hashlib,importlib.util,json,os,subprocess
from pathlib import Path
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent
SDK=ROOT.parents[1]/'toolchain'
def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
    out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
    spec=importlib.util.spec_from_file_location('native_sdk',SDK/'prepare.py');sdk=importlib.util.module_from_spec(spec);spec.loader.exec_module(sdk)
    library=sdk.prepare();target=ROOT/'target/runtime-js/cargo'
    flags=f'-C link-arg=-T{SDK.parent}/user/user.ld '+sdk.overlay_rustflags()+' --cfg=getrandom_backend="custom"'
    command=['cargo','build','--release','--locked','--manifest-path',str(HERE/'wasm-tests/Cargo.toml'),'--target',str(SDK/f'target/{a.arch}-unknown-dross.json'),'-Zjson-target-spec','-Zbuild-std=std,panic_abort','-Zbuild-std-features=compiler-builtins-mem','--jobs','4']
    env=dict(os.environ,RUSTC_BOOTSTRAP='1',__CARGO_TESTS_ONLY_SRC_ROOT=str(library),CARGO_TARGET_DIR=str(target),RUSTFLAGS=flags,LADYBIRD_LINKS_AK='1',CC=str(SDK/'mesa/compiler.py'),CXX=str(SDK/'mesa/compiler.py')+' --cxx',AR=str(SDK/'c-runtime/ar'),CFLAGS=f'--dross-arch={a.arch}',CXXFLAGS=f'--dross-arch={a.arch}')
    with (out/'build.log').open('w') as log:result=subprocess.run(command,env=env,cwd=SDK.parent,stdout=log,stderr=subprocess.STDOUT)
    binary=target/f'{a.arch}-unknown-dross/release/ladybird-wasm-execution-tests'
    record={'command':command,'arch':a.arch,'RUSTFLAGS':flags,'returncode':result.returncode,'executable':str(binary),'test_source_sha256':hashlib.sha256((ROOT/'target/upstream/Libraries/LibWasm/Engine/tests/execution.rs').read_bytes()).hexdigest()}
    if result.returncode==0:record['executable_sha256']=hashlib.sha256(binary.read_bytes()).hexdigest()
    (out/'build.json').write_text(json.dumps(record,indent=2)+'\n');print((out/'build.log').read_text()[-10000:]);return result.returncode
if __name__=='__main__':raise SystemExit(main())
