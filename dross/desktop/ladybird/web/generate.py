#!/usr/bin/env python3
"""Run pinned upstream Web/graphics generators without a host browser build."""
import argparse, hashlib, json, os, re, shutil, subprocess
from pathlib import Path
HERE=Path(__file__).resolve().parent

def generate(source, out):
    source=Path(source).resolve();out=Path(out).resolve();libraries=out/'source'
    libraries.mkdir(parents=True,exist_ok=True)
    wrappers=out/'generator-wrappers'
    wrappers.mkdir(parents=True,exist_ok=True)
    generator=(source/'Meta/CMake/libweb_generators.cmake').read_text().replace('include("idl_files.cmake")','include("${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/idl_files.cmake")')
    (wrappers/'libweb_generators.cmake').write_text(generator)
    for name in ['LibWeb','LibWebCommon','LibGfx','LibCompositing','LibRequests','LibMedia','LibMediaClient','LibAudio','LibMediaCodecs','LibWebView','LibWebRTCClient','LibImageDecoderClient']:
        shutil.copytree(source/'Libraries'/name,libraries/name,dirs_exist_ok=True)
        cmake=(source/'Libraries'/name/'CMakeLists.txt').read_text()
        fsname=re.search(r'ladybird_lib\('+name+r'\s+(\w+)',cmake).group(1)
        macro=fsname.upper()+'_API'
        (libraries/name/'Export.h').write_text('#pragma once\n#define '+macro+'\n')
        if name=='LibWeb':continue
        wrapper=wrappers/name;wrapper.mkdir(parents=True,exist_ok=True)
        ipc='\n'.join(re.findall(r'^\s*compile_ipc\(.*$',cmake,re.M))
        if name=='LibWebCommon':
            ipc=ipc.replace('compile_ipc(Page/InputEvent.ipc', 'compile_ipc("${GENERATED_LIBRARIES}/LibWebCommon/Page/InputEvent.ipc"')
        extra='\n'.join(re.findall(r'^invoke_py_\w+\(.*?^\)',cmake,re.M|re.S)) if name in ['LibWebCommon','LibGfx','LibCompositing','LibMedia'] else ''
        (wrapper/'CMakeLists.txt').write_text(f'''set(CMAKE_CURRENT_SOURCE_DIR "${{LADYBIRD_SOURCE_DIR}}/Libraries/{name}")
add_library({name} OBJECT EXCLUDE_FROM_ALL "${{DROSS_WEB_CODEGEN}}/dummy.cpp")
set_target_properties({name} PROPERTIES LADYBIRD_EXPORT_MACRO {macro})
{extra}
{ipc}
''')
    for patch in ['native.patch', 'keyboard.patch']:
        subprocess.run(['patch','--batch','--fuzz=0','-p1','-d',str(libraries),'-i',str(HERE/patch)],check=True)
    import importlib.util
    spec=importlib.util.spec_from_file_location('native_downloads',HERE.parent/'downloads/prepare.py')
    downloads=importlib.util.module_from_spec(spec);spec.loader.exec_module(downloads)
    downloads.install(libraries/'LibWebView',source/'Libraries/LibWebView')
    version=re.search(r'project\(ladybird\s+VERSION\s+(\S+)',(source/'CMakeLists.txt').read_text()).group(1)
    variables={'LADYBIRD_BROWSER_VERSION':version,'CMAKE_BUILD_TYPE':'Release','browser_product_name':'Ladybird','browser_release_stage':'','browser_is_release_build':'0','browser_is_final_release':'0'}
    header=(source/'Libraries/LibCore/BrowserVersion.h.in').read_text()
    for name,value in variables.items():header=header.replace('@'+name+'@',value)
    (libraries/'LibCore').mkdir(exist_ok=True)
    (libraries/'LibCore/BrowserVersion.h').write_text(header)
    commands=[['cmake','-S',str(HERE/'codegen'),'-B',str(out/'codegen'),'-G','Ninja',
               '-DLADYBIRD_SOURCE_DIR='+str(source),'-DGENERATOR_WRAPPERS='+str(wrappers),
               '-DGENERATED_LIBRARIES='+str(libraries),'-DDROSS_WEB_CODEGEN='+str(HERE/'codegen')],
              ['cmake','--build',str(out/'codegen'),'--target','ladybird_codegen_accumulator','-j','4']]
    for command in commands:subprocess.run(command,check=True,env=dict(os.environ,PYTHONDONTWRITEBYTECODE="1"))
    files={str(p.relative_to(libraries)):hashlib.sha256(p.read_bytes()).hexdigest() for p in libraries.rglob('*') if p.is_file() and not (source/'Libraries'/p.relative_to(libraries)).exists()}
    manifest={'source':str(source),'output':str(libraries),'commands':commands,'generated':files,'rust_bindings':str(libraries/'LibWeb/Bindings/RustBindings.rs')}
    (out/'generators.json').write_text(json.dumps(manifest,indent=2)+'\n')
    return libraries
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source',required=True,type=Path);p.add_argument('--out',required=True,type=Path);a=p.parse_args();generate(a.source,a.out)
