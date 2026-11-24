#!/usr/bin/env python3
"""Build Ladybird's pinned curl with native capability socket operations."""
import argparse, hashlib, json, shutil, subprocess, sys, tarfile
from pathlib import Path
sys.dont_write_bytecode=True
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent
SDK=ROOT.parents[1]/'toolchain'
sys.path.insert(0,str(ROOT))
from dependencies import fetch,unpack,native_toolchain_identity,native_toolchain_flag,prepare_cmake_cache
PIN={'version':'8.23.0','url':'https://codeload.github.com/curl/curl/tar.gz/refs/tags/curl-8_23_0','sha512':'e1003f374675a6ae50463995a6c705208c4247120093f1fcccf030847161235b3dfc0e40927114ccbc5b4530893990ccb96ec15400ffe4bcb275d26a0499f10e'}
def build(arch,out,jobs):
    out.mkdir(parents=True,exist_ok=True)
    archive=fetch(PIN['url'],ROOT/'target/dependencies/curl.tar.gz',PIN['sha512'])
    with tarfile.open(archive) as packed: archive_prefix=packed.getmembers()[0].name+'/'
    pristine=unpack(archive,out/'upstream',archive_prefix)
    source=out/'source'
    if not source.exists():shutil.copytree(pristine,source)
    for name in ['lib/curl_setup.h','lib/CMakeLists.txt','lib/socketpair.c','lib/curlx/nonblock.c','lib/vtls/openssl.c','lib/curl_fopen.c','lib/curlx/win32-fopen.h','lib/file.c','lib/netrc.c','lib/cookie.c','lib/altsvc.c','lib/hsts.c','lib/vquic/cf-ngtcp2-cmn.c']:
        shutil.copy2(pristine/name,source/name)
    for name in ['native-curl.h','native-curl.c','native-curl-files.h','native-curl-files.c','native-network.h']:shutil.copy2(HERE/name,source/'lib'/name)
    cmake=source/'lib/CMakeLists.txt';cmake.write_text(cmake.read_text().replace('# The rest of the build','list(APPEND CSOURCES native-curl.c native-curl-files.c)\n# The rest of the build'))
    nonblock=source/'lib/curlx/nonblock.c';nonblock.write_text('#include \"curl_setup.h\"\n#include \"curlx/nonblock.h\"\nint curlx_nonblock(curl_socket_t fd,int mode){return ladybird_curl_nonblock(fd,mode); }\n')
    wake=source/'lib/socketpair.c';wake.write_text('#include \"curl_setup.h\"\n#include \"socketpair.h\"\n#include \"native-network.h\"\nint Curl_wakeup_init(curl_socket_t s[2],bool nonblocking){(void)nonblocking;s[0]=s[1]=ladybird_dross_socket_wake_create();if(s[0]<0){errno=-s[0];s[0]=s[1]=CURL_SOCKET_BAD;return -1;}return 0;}\nvoid Curl_wakeup_destroy(curl_socket_t s[2]){if(s[0]!=CURL_SOCKET_BAD)ladybird_dross_socket_close(s[0]);s[0]=s[1]=CURL_SOCKET_BAD;}\nint Curl_wakeup_signal(curl_socket_t s[2]){int code=ladybird_dross_socket_wake(s[1],false);return code<0?-code:0;}\nCURLcode Curl_wakeup_consume(curl_socket_t s[2],bool all){(void)all;return ladybird_dross_socket_wake(s[0],true)<0?CURLE_RECV_ERROR:CURLE_OK;}\n')
    setup=source/'lib/curl_setup.h';text=setup.read_text();text=text.replace('#endif /* HEADER_CURL_SETUP_H */','#include "native-curl.h"\n#endif /* HEADER_CURL_SETUP_H */');setup.write_text(text)
    files=source/'lib/curlx/win32-fopen.h';text=files.read_text().replace('#include "curlx/multibyte.h"','#include "curlx/multibyte.h"\n#include "native-curl-files.h"')
    for before,after in [('curlx_fstat             fstat','curlx_fstat             ladybird_curl_file_stat'),('curlx_stat              stat','curlx_stat              ladybird_curl_path_stat'),('curlx_open              open','curlx_open              ladybird_curl_file_open'),('curlx_close             close','curlx_close             ladybird_curl_file_close'),('curlx_rename            rename','curlx_rename            ladybird_curl_rename')]:text=text.replace(before,after)
    files.write_text(text)
    import re
    for name in ['lib/curl_fopen.c','lib/netrc.c','lib/cookie.c','lib/altsvc.c','lib/hsts.c','lib/vquic/cf-ngtcp2-cmn.c']:
        path=source/name;text=path.read_text();text=re.sub(r'curlx_fstat\(fileno\(([^)]+)\),',r'ladybird_curl_stream_stat(\1,',text);text=re.sub(r'\bunlink\(', 'ladybird_curl_unlink(', text);path.write_text(text)
    path=source/'lib/file.c';text=path.read_text().replace('write(fd,','ladybird_curl_file_write(fd,').replace('read(fd,','ladybird_curl_file_read(fd,').replace('curl_lseek(fd,','ladybird_curl_file_seek(fd,');path.write_text(text)
    path=source/'lib/curl_fopen.c';text=path.read_text();start=text.index('  result = CURLE_WRITE_ERROR;\n#ifdef _WIN32');end=text.index('  *tempname = tempstore;',start)
    text=text[:start]+'  result = CURLE_WRITE_ERROR;\n  *fh = curlx_fopen(tempstore, "wx");\n  if(!*fh)\n    goto fail;\n\n'+text[end:];path.write_text(text)
    path=source/'lib/vtls/openssl.c';text=path.read_text().replace('X509_STORE_load_file(store, ssl_cafile)','ladybird_curl_load_certificates(store, ssl_cafile)');path.write_text(text)
    path=source/'lib/vquic/cf-ngtcp2-cmn.c';path.write_text(path.read_text().replace('write(ctx->qlogfd,', 'ladybird_curl_file_write(ctx->qlogfd,'))
    native=ROOT/'target/native-deps'/arch/'install';protocols=ROOT/'target/protocols'/arch/'install';prefix=out/'install'
    tools=out/'tools';tools.mkdir(exist_ok=True)
    wrappers={}
    for name,args in [('cc',[str(SDK/'mesa/compiler.py'),'--dross-arch='+arch]),('ar',['zig','ar']),('ranlib',['zig','ranlib'])]:
        p=tools/name;p.write_text('#!/usr/bin/env python3\nimport os,sys\na='+repr(args)+'+sys.argv[1:]\nos.execvp(a[0],a)\n');p.chmod(0o755);wrappers[name]=p
    flags='-O2 -D_GNU_SOURCE -fno-pic -ffunction-sections -fdata-sections '+native_toolchain_flag()
    if arch=='x86_64':flags+=' -mno-red-zone'
    tc=out/'toolchain.cmake';tc.write_text('\n'.join([
        'set(CMAKE_SYSTEM_NAME Generic)',f'set(CMAKE_SYSTEM_PROCESSOR {arch})',
        f'set(CMAKE_C_COMPILER "{wrappers["cc"]}")',f'set(CMAKE_AR "{wrappers["ar"]}")',f'set(CMAKE_RANLIB "{wrappers["ranlib"]}" CACHE FILEPATH "Native ELF ranlib" FORCE)',
        'set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)',f'set(CMAKE_C_FLAGS "{flags}" CACHE STRING "Native C flags" FORCE)',
        f'set(CMAKE_FIND_ROOT_PATH "{prefix};{native};{protocols}")','set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)','set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)','set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)','set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)'])+'\n')
    options={'BUILD_CURL_EXE':'OFF','BUILD_SHARED_LIBS':'OFF','BUILD_STATIC_LIBS':'ON','BUILD_TESTING':'OFF','BUILD_LIBCURL_DOCS':'OFF','BUILD_MISC_DOCS':'OFF','ENABLE_CURL_MANUAL':'OFF','CURL_USE_PKGCONFIG':'OFF','CURL_USE_CMAKECONFIG':'OFF','CURL_USE_OPENSSL':'ON','OPENSSL_USE_STATIC_LIBS':'TRUE','OPENSSL_ROOT_DIR':native,'OPENSSL_INCLUDE_DIR':native/'include','OPENSSL_CRYPTO_LIBRARY':native/'lib/libcrypto.a','OPENSSL_SSL_LIBRARY':native/'lib/libssl.a',
      'USE_NGHTTP2':'ON','USE_NGTCP2':'ON','NGHTTP2_INCLUDE_DIR':protocols/'include','NGHTTP2_LIBRARY':protocols/'lib/libnghttp2.a','NGHTTP3_INCLUDE_DIR':protocols/'include','NGHTTP3_LIBRARY':protocols/'lib/libnghttp3.a','NGTCP2_INCLUDE_DIR':protocols/'include','NGTCP2_LIBRARY':protocols/'lib/libngtcp2.a','NGTCP2_CRYPTO_OSSL_LIBRARY':protocols/'lib/libngtcp2_crypto_ossl.a','NGTCP2_USE_STATIC_LIBS':'TRUE','NGHTTP2_USE_STATIC_LIBS':'TRUE','NGHTTP3_USE_STATIC_LIBS':'TRUE',
      'CURL_BROTLI':'ON','BROTLI_INCLUDE_DIR':native/'include','BROTLICOMMON_LIBRARY':native/'lib/libbrotlicommon.a','BROTLIDEC_LIBRARY':native/'lib/libbrotlidec.a','CURL_ZSTD':'ON','ZSTD_INCLUDE_DIR':native/'include','ZSTD_LIBRARY':native/'lib/libzstd.a','ZLIB_INCLUDE_DIR':native/'include','ZLIB_LIBRARY':native/'lib/libz.a',
      'CURL_USE_LIBPSL':'ON','LIBPSL_INCLUDE_DIR':native/'include','LIBPSL_LIBRARY':native/'lib/libpsl.a',
      'USE_LIBIDN2':'OFF','CURL_USE_LIBSSH2':'OFF','CURL_DISABLE_TELNET':'ON','CURL_DISABLE_LDAP':'ON','CURL_DISABLE_LDAPS':'ON','CURL_DISABLE_WEBSOCKETS':'OFF','ENABLE_UNIX_SOCKETS':'OFF','ENABLE_THREADED_RESOLVER':'ON',
      'CURL_CA_BUNDLE':'/etc/ssl/certs/ca-certificates.crt','CURL_CA_PATH':'none','CURL_CA_FALLBACK':'OFF',
      # Native sockets have readiness and wake channels, not host Unix fds.
      'HAVE_RECV':'1','HAVE_SEND':'1','HAVE_SOCKET':'1','RECV_TYPE_ARG1':'int','RECV_TYPE_ARG2':'void *','RECV_TYPE_ARG3':'size_t','RECV_TYPE_ARG4':'int','RECV_TYPE_RETV':'ssize_t','SEND_TYPE_ARG1':'int','SEND_TYPE_ARG2':'void *','SEND_TYPE_ARG3':'size_t','SEND_TYPE_ARG4':'int','SEND_TYPE_RETV':'ssize_t','HAVE_POLL':'1','HAVE_GETADDRINFO':'1','HAVE_FREEADDRINFO':'1','HAVE_FCNTL_O_NONBLOCK':'1',
      'HAVE_SENDMSG':'0','HAVE_RECVMSG':'0','HAVE_PIPE':'0','HAVE_PIPE2':'0','HAVE_EVENTFD':'0','HAVE_SOCKETPAIR':'0','HAVE_GETIFADDRS':'0','HAVE_IF_NAMETOINDEX':'0','HAVE_LINUX_TCP_H':'0','HAVE_FORK':'0','HAVE_GETPWUID_R':'0','HAVE_GETPWUID':'0','HAVE_SIGACTION':'0','HAVE_SIGNAL':'0'}
    commands=[]
    def run(command):
        command=[str(x)for x in command];commands.append(command);print(' '.join(command),flush=True);subprocess.run(command,check=True)
    fresh,stamp,key=prepare_cmake_cache(out/'build')
    run(['cmake',*fresh,'-G','Ninja','-S',source,'-B',out/'build','-DCMAKE_TOOLCHAIN_FILE='+str(tc),'-DCMAKE_BUILD_TYPE=Release','-DCMAKE_INSTALL_PREFIX='+str(prefix),*[f'-D{k}={v}'for k,v in options.items()]])
    stamp.write_text(json.dumps(key,indent=2)+'\n')
    run(['cmake','--build',out/'build','-j',jobs,'--target','libcurl_static'])
    run(['cmake','--install',out/'build'])
    (out/'build.json').write_text(json.dumps({
        'arch': arch, 'pin': PIN, 'commands': commands, 'toolchain': native_toolchain_identity(),
        'archive': str(prefix/'lib/libcurl.a'),
        'archive_sha256': hashlib.sha256((prefix/'lib/libcurl.a').read_bytes()).hexdigest(),
        'includes': [str(prefix/'include')],
        'configuration': {key: str(value) for key, value in options.items()},
        'native_sources_sha256': {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
                                  for p in HERE.glob('native-*') if p.is_file()},
        'prepared_source_sha256': {str(p.relative_to(source)): hashlib.sha256(p.read_bytes()).hexdigest()
                                  for p in sorted((source/'lib').rglob('*')) if p.is_file()},
        'dependencies': {name: {'manifest': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
                         for name, path in [('native', native.parent/'build.json'), ('protocols', protocols.parent/'build.json')]},
    }, indent=2)+'\n')
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],required=True);p.add_argument('--out',type=lambda p:Path(p).resolve(),required=True);p.add_argument('-j',type=int,default=4);a=p.parse_args();build(a.arch,a.out,a.j)
