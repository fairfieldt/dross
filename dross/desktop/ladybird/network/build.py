#!/usr/bin/env python3
"""Compile original LibTLS over native socket BIO and delegated certificate files."""
import argparse,hashlib,importlib.util,json,shutil,subprocess,sys
from pathlib import Path
sys.dont_write_bytecode=True
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent
SDK=ROOT.parents[1]/'toolchain'
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module);return module
def build(arch,out,gc):
    source=load('upstream',ROOT/'prepare.py').prepare()
    out.mkdir(parents=True,exist_ok=True);generated=out/'source'
    for name in ['LibTLS','LibCrypto']:
        shutil.copytree(source/'Libraries'/name,generated/name,dirs_exist_ok=True)
    for name in ['NativeTLS.h','NativeTLS.cpp','native-network.h']:shutil.copy2(HERE/name,generated/'LibTLS'/name)
    path=generated/'LibTLS/TLSv12.cpp';text=path.read_text()
    text=text.replace('#include <LibTLS/TLSv12.h>','#include <LibTLS/TLSv12.h>\n#include <LibTLS/NativeTLS.h>\n#include <LibCore/native.h>')
    start=text.index('static void wait_for_activity(');end=text.index('\nvoid TLSv12::handle_fatal_error()',start);text=text[:start]+text[end:]
    start=text.index('    if (options.root_certificates_path.has_value()) {');end=text.index('    // Require a minimum TLS version',start)
    text=text[:start]+'    TRY(native_load_certificates(ssl_ctx, options.root_certificates_path));\n\n'+text[end:]
    text=text.replace('BIO_new_socket(socket->fd(), 0)','native_socket_bio(socket->fd())')
    text=text.replace('    while (true) {\n        auto ret = SSL_connect(ssl);','    auto deadline = ladybird_dross_clock() + 30ull * 1000000000;\n    while (true) {\n        auto ret = SSL_connect(ssl);')
    for mode in ['true','false']:
        text=text.replace(f'            wait_for_activity(socket->fd(), {mode});',f'            TRY(native_wait_for_activity(socket->fd(), {mode}, deadline));')
    path.write_text(text)
    flags=['-std=c++23','-O2','-fno-exceptions','-frtti','-ffunction-sections','-fdata-sections','-fno-pic','-D_GNU_SOURCE','-DNDEBUG','-Wno-user-defined-literals',f'-I{gc}/ak/source',f'-I{gc}/source',f'-I{generated}',f'-I{ROOT}/target/native-deps/{arch}/install/include']
    if arch=='x86_64':flags+=['-mno-red-zone']
    commands=[];objects=[]
    for name in ['TLSv12','NativeTLS']:
        obj=out/(name+'.o');command=[str(SDK/'mesa/compiler.py'),'--cxx','--dross-arch='+arch,*flags,'-c',str(generated/f'LibTLS/{name}.cpp'),'-o',str(obj)]
        commands.append(command);subprocess.run(command,check=True);objects.append(obj)
    archive=out/'libladybird_tls_native.a';archive.unlink(missing_ok=True);subprocess.run(['zig','ar','crs',str(archive),*[str(p) for p in objects]],check=True)
    record={'arch':arch,'commands':commands,'archive':str(archive),'include_dirs':[str(generated)],'upstream':json.loads((ROOT/'upstream.json').read_text()),'port_files':{p.name:hashlib.sha256(p.read_bytes()).hexdigest()for p in HERE.iterdir() if p.is_file()}}
    (out/'build.json').write_text(json.dumps(record,indent=2)+'\n');print(archive)
if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],default='x86_64');parser.add_argument('--out',type=Path,required=True);parser.add_argument('--gc',type=Path,required=True);a=parser.parse_args();build(a.arch,a.out.resolve(),a.gc.resolve())
