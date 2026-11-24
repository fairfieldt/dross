#!/usr/bin/env python3
"""Build original RequestServer over native sockets, IPC and response channels."""
import argparse,concurrent.futures,hashlib,importlib.util,json,re,shutil,subprocess,sys
from pathlib import Path
sys.dont_write_bytecode=True
HERE=Path(__file__).resolve().parent
ROOT=HERE.parents[1]
SDK=ROOT.parents[1]/'toolchain'
def module(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m
def build(a):
    source=module('upstream',ROOT/'prepare.py').prepare()
    out=a.out;out.mkdir(parents=True,exist_ok=True);generated=out/'source';generated.mkdir(exist_ok=True)
    dependencies=module('deps',ROOT/'dependencies.py')
    service=generated/'RequestServer';shutil.copytree(source/'Services/RequestServer',service,dirs_exist_ok=True)
    for name in ['LibDNS','LibWebSocket']:
        shutil.copytree(source/'Libraries'/name,generated/name,dirs_exist_ok=True)
        (generated/name/'Export.h').write_text(f'#pragma once\n#define {name[3:].upper()}_API\n')
    for name in ['Native.h','RequestPipe.cpp']:shutil.copy2(HERE/name,service/name)
    connection=service/'ConnectionFromClient.cpp';text=connection.read_text().replace('Core::Notifier::construct(sockfd, type)','Core::Notifier::construct(sockfd, type, Core::Notifier::Backend::NativeSocket)');connection.write_text(text)
    request=service/'Request.cpp';text='#include <RequestServer/Native.h>\n'+request.read_text()
    for before,after in [('Core::System::close(','native_close('),('Core::System::dup(','native_duplicate('),('Core::System::send(','native_send('),('Core::System::recv(','native_receive(')]:text=text.replace(before,after)
    text=text.replace('Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0, status_fds)','native_channel_pair(status_fds)')
    # Native channel reads/writes are nonblocking and use capability readiness.
    text=re.sub(r'    TRY\(Core::System::set_socket_blocking\(status_fds\[[01]\], false\)\);\n','',text)
    text=re.sub(r'    \(void\)Core::System::set_socket_blocking\(m_import->(?:body|status)_fd, false\);\n','',text);request.write_text(text)
    anchor='    if (auto const& path = default_certificate_path(); !path.is_empty())\n        set_option(CURLOPT_CAINFO, path.characters());'
    text=request.read_text().replace(anchor,anchor+'\n    else\n        VERIFY(native_configure_ca(m_curl_easy_handle) == CURLE_OK);');request.write_text(text)
    websocket=service/'WebSocketImplCurl.cpp';text='#include <RequestServer/Native.h>\n'+websocket.read_text();anchor='    if (auto root_certs = info.root_certificates_path(); root_certs.has_value())\n        set_option(CURLOPT_CAINFO, root_certs->characters());';text=text.replace(anchor,anchor+'\n    else\n        VERIFY(native_configure_ca(m_easy_handle) == CURLE_OK);');websocket.write_text(text)
    shutil.copy2(HERE/'service.cpp' ,service/'NativeService.cpp')
    includes=[generated,a.gc/'source',a.gc/'ak/source',a.ipc/'source',a.clients/'source',a.js/'source',a.web/'source',a.web/'codegen/Services',a.web/'codegen',ROOT/'target/network'/a.arch/'source',ROOT/'target/curl'/a.arch/'install/include',ROOT/'target/native-deps'/a.arch/'install/include',source/'Libraries',source/'Services',ROOT/'target/client-deps']
    flags=['-std=c++23','-O2','-fno-exceptions','-frtti','-fno-pic','-ffunction-sections','-fdata-sections','-D_GNU_SOURCE','-DNDEBUG','-DLIBJS_STATIC_DEFINE','-Wno-user-defined-literals',*['-I'+str(p)for p in includes]]
    if a.arch=='x86_64':flags+=['-mno-red-zone']
    commands=[];objects=[]
    for name,folder in [('RequestServer',source/'Services/RequestServer'),('LibDNS',source/'Libraries/LibDNS'),('LibWebSocket',source/'Libraries/LibWebSocket')]:
        names=re.search(r'set\(SOURCES\s*\n(.*?)\n\)',(folder/'CMakeLists.txt').read_text(),re.S).group(1).split()
        if name=='RequestServer':names+=['NativeService.cpp']
        for file in names:
            if not file.endswith('.cpp'):continue
            obj=out/(name+'-'+file.replace('/','-')+'.o');objects.append(obj)
            commands.append([SDK/'mesa/compiler.py','--cxx','--dross-arch='+a.arch,*flags,'-c',generated/name/file,'-o',obj])
    def run(command):
        print(' '.join(map(str,command)),flush=True);subprocess.run(list(map(str,command)),check=True)
    with concurrent.futures.ThreadPoolExecutor(a.j)as pool:list(pool.map(run,commands))
    archive=out/'libladybird_requestserver_native.a';archive.unlink(missing_ok=True);run(['zig','ar','crs',archive,*objects])
    (out/'build.json').write_text(json.dumps({'arch':a.arch,'archive':str(archive),'includes':[str(generated)],'source_sha256':{str(p.relative_to(generated)):hashlib.sha256(p.read_bytes()).hexdigest()for p in sorted(generated.rglob('*'))if p.is_file()},'commands':[[str(v)for v in command]for command in commands],'dependencies':{name:str(getattr(a,name)/'build.json')for name in ['gc','ipc','clients','js','web']}},indent=2)+'\n')
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],required=True)
    for name in ['out','gc','ipc','clients','js','web']:p.add_argument('--'+name,type=lambda p:Path(p).resolve(),required=True)
    p.add_argument('-j',type=int,default=4);build(p.parse_args())
