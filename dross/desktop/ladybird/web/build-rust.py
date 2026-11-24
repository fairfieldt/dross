#!/usr/bin/env python3
"""Build native upstream Web bindings against the shared prepared runtime source."""
import argparse, hashlib, importlib.util, json, os, subprocess
from pathlib import Path
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent
SDK=ROOT.parents[1]/'toolchain'

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],required=True);p.add_argument('--source',type=Path,default=ROOT/'target/runtime-js/source');p.add_argument('--generated',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
    source=a.source.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
    bindings=a.generated.resolve()/'LibWeb/Bindings/RustBindings.rs'
    if not bindings.is_file():raise SystemExit('run web/generate.py first')
    spec=importlib.util.spec_from_file_location('native_sdk',SDK/'prepare.py');sdk=importlib.util.module_from_spec(spec);spec.loader.exec_module(sdk)
    library=sdk.prepare();target=ROOT/'target/runtime-js/cargo'
    flags=f'-C link-arg=-T{SDK.parent}/user/user.ld '+sdk.overlay_rustflags()+' --cfg=getrandom_backend="custom"'
    command=['cargo','build','--release','--locked','--manifest-path',str(source/'Cargo.toml'),'-p','libweb_bindings_rust','-p','libweb_content_blocker_rust','-p','libgfx_rust','-p','libxml_rust','--no-default-features','--target',str(SDK/f'target/{a.arch}-unknown-dross.json'),'-Zjson-target-spec','-Zbuild-std=std,panic_abort','-Zbuild-std-features=compiler-builtins-mem','--message-format=json','--jobs','4']
    if a.arch!='riscv64':command+=['--features','libweb_bindings_rust/jit']
    env=dict(os.environ,RUSTC_BOOTSTRAP='1',__CARGO_TESTS_ONLY_SRC_ROOT=str(library),CARGO_TARGET_DIR=str(target),RUSTFLAGS=flags,LADYBIRD_LINKS_AK='1',LIBWEB_RUST_BINDINGS=str(bindings),CC=str(SDK/'mesa/compiler.py'),CXX=str(SDK/'mesa/compiler.py')+' --cxx',AR=str(SDK/'c-runtime/ar'),CFLAGS=f'--dross-arch={a.arch}',CXXFLAGS=f'--dross-arch={a.arch}')
    record={'command':command,'arch':a.arch,'source':str(source),'rust_bindings':str(bindings),'rust_bindings_sha256':hashlib.sha256(bindings.read_bytes()).hexdigest(),'RUSTFLAGS':flags,'artifacts':[],'build_scripts':[]}
    with (out/'build.log').open('w') as log:
        process=subprocess.Popen(command,cwd=SDK.parent,env=env,stdout=subprocess.PIPE,stderr=log,text=True)
        for line in process.stdout:
            message=json.loads(line)
            if message.get('reason')=='compiler-message':log.write(message['message'].get('rendered',''))
            elif message.get('reason')=='compiler-artifact':record['artifacts'].append({key:message[key] for key in ['package_id','target','filenames']})
            elif message.get('reason')=='build-script-executed':record['build_scripts'].append({key:message[key] for key in ['package_id','out_dir']})
        record['returncode']=process.wait()
    (out/'build.json').write_text(json.dumps(record,indent=2)+'\n')
    print((out/'build.log').read_text()[-16000:]);return record['returncode']
if __name__=='__main__':raise SystemExit(main())
