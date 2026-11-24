#include <LibTLS/TLSv12.h>
#include <LibTLS/NativeTLS.h>
#include <LibCore/EventLoop.h>
#include <LibCore/native-network.h>
#include <LibCore/native.h>
#include <openssl/ssl.h>
#include <openssl/pem.h>
#include <openssl/x509v3.h>
#include <openssl/err.h>
#include <AK/ScopeGuard.h>
#include <stdio.h>
static SSL_CTX* server_context;
static BIO* fixture_pem[2];
extern "C" int ladybird_network_certificates(unsigned char const** good,size_t* good_size,unsigned char const** wrong,size_t* wrong_size){
    for(int i=0;i<2;++i){
        auto* key=EVP_PKEY_Q_keygen(nullptr,nullptr,"ED25519");auto* cert=X509_new();
        if(!key||!cert||!X509_set_version(cert,2)||!ASN1_INTEGER_set(X509_get_serialNumber(cert),i+1)||!X509_gmtime_adj(X509_getm_notBefore(cert),-60)||!X509_gmtime_adj(X509_getm_notAfter(cert),3600)||!X509_set_pubkey(cert,key))return 1;
        auto* name=X509_get_subject_name(cert);if(!X509_NAME_add_entry_by_txt(name,"CN",MBSTRING_ASC,reinterpret_cast<unsigned char const*>("fixture.test"),-1,-1,0)||!X509_set_issuer_name(cert,name))return 2;
        auto* extension=X509V3_EXT_conf_nid(nullptr,nullptr,NID_subject_alt_name,const_cast<char*>("DNS:fixture.test"));if(!extension||!X509_add_ext(cert,extension,-1)||!X509_sign(cert,key,nullptr))return 3;X509_EXTENSION_free(extension);
        fixture_pem[i]=BIO_new(BIO_s_mem());if(!fixture_pem[i]||!PEM_write_bio_X509(fixture_pem[i],cert))return 4;
        if(i==0){server_context=SSL_CTX_new(TLS_server_method());if(!server_context||!SSL_CTX_use_certificate(server_context,cert)||!SSL_CTX_use_PrivateKey(server_context,key))return 5;}
        EVP_PKEY_free(key);X509_free(cert);
    }
    *good_size=BIO_get_mem_data(fixture_pem[0],good);*wrong_size=BIO_get_mem_data(fixture_pem[1],wrong);return 0;
}
extern "C" void ladybird_network_certificates_free(){for(auto* bio:fixture_pem)BIO_free(bio);SSL_CTX_free(server_context);}
static bool wait_ssl(SSL* ssl,int result,int id,u64 deadline){
    auto error=SSL_get_error(ssl,result);
    if(error!=SSL_ERROR_WANT_READ&&error!=SSL_ERROR_WANT_WRITE){fprintf(stderr,"server SSL error=%d ret=%d errno=%d flags=%d\n",error,result,errno,BIO_get_retry_flags(SSL_get_rbio(ssl)));ERR_print_errors_cb([](char const* line,size_t n,void*){fwrite(line,1,n,stderr);return 1;},nullptr);return false;}
    return !TLS::native_wait_for_activity(id,error==SSL_ERROR_WANT_READ,deadline).is_error();
}
extern "C" int ladybird_network_tls_server(int id,bool accepted){
    auto* ssl=SSL_new(server_context);if(!ssl)return 1;ScopeGuard free=[ssl]{SSL_free(ssl);};
    auto* bio=TLS::native_socket_bio(id);if(!bio)return 2;SSL_set_bio(ssl,bio,bio);auto deadline=ladybird_dross_clock()+15ull*1000000000;
    while(true){auto result=SSL_accept(ssl);if(result==1)break;if(!wait_ssl(ssl,result,id,deadline))return accepted?3:0;}
    if(!accepted){char byte;while(true){auto result=SSL_read(ssl,&byte,1);if(result>0)return 4;if(!wait_ssl(ssl,result,id,deadline))return 0;}}
    char bytes[4];int count=0;while(count<4){auto result=SSL_read(ssl,bytes+count,4-count);if(result>0){count+=result;continue;}if(!wait_ssl(ssl,result,id,deadline))return 5;}
    if(memcmp(bytes,"ping",4))return 6;
    count=0;while(count<4){auto result=SSL_write(ssl,"pong"+count,4-count);if(result>0){count+=result;continue;}if(!wait_ssl(ssl,result,id,deadline))return 7;}
    SSL_shutdown(ssl);return 0;
}
extern "C" int ladybird_network_tls_client(unsigned short port,int mode){
    Core::EventLoop loop;
    TLS::Options options;options.root_certificates_path=mode==2?"/wrong-ca.pem":"/test-ca.pem";
    auto result=mode==1?TLS::TLSv12::connect(Core::SocketAddress(IPv4Address(127,0,0,1),port),"wrong.test",options):TLS::TLSv12::connect("fixture.test",port,options);
    if(mode!=0)return result.is_error()?0:1;
    if(result.is_error()){warnln("native TLS connect: {}",result.error());return 2;}
    auto socket=result.release_value();size_t sent=0;while(sent<4){auto n=socket->write_some({reinterpret_cast<u8 const*>("ping")+sent,4-sent});if(n.is_error()){if(n.error().code()!=EAGAIN)return 3;continue;}sent+=n.release_value();}
    u8 bytes[4];size_t received=0;auto deadline=ladybird_dross_clock()+15ull*1000000000;
    while(received<4){auto n=socket->read_some({bytes+received,4-received});if(n.is_error()){if(n.error().code()!=EAGAIN)return 4;if(ladybird_dross_clock()>deadline)return 5;loop.pump(Core::EventLoop::WaitMode::PollForEvents);continue;}auto count=n.release_value().size();if(!count)return 6;received+=count;}
    return memcmp(bytes,"pong",4)?7:0;
}
extern "C" int ladybird_network_core_echo(unsigned short port){
    Core::EventLoop loop;auto result=Core::TCPSocket::connect("fixture.test",port);if(result.is_error())return 1;auto socket=result.release_value();
    if(socket->set_blocking(false).is_error())return 2;
    bool ready=false;socket->on_ready_to_read=[&]{ready=true;};
    auto written=socket->write_some({reinterpret_cast<u8 const*>("native"),6});if(written.is_error()||written.value()!=6)return 3;
    auto deadline=ladybird_dross_clock()+5ull*1000000000;
    while(!ready&&ladybird_dross_clock()<deadline)loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    if(!ready)return 4;u8 bytes[6];auto read=socket->read_some(bytes);if(read.is_error()||read.value().size()!=6||memcmp(bytes,"native",6))return 5;
    socket->set_notifications_enabled(false);socket->close();return 0;
}

#include <curl/curl.h>
#include <pthread.h>
extern "C" int ladybird_network_https_server(int id,bool accepted){
    auto* ssl=SSL_new(server_context);if(!ssl)return 1;ScopeGuard free=[ssl]{SSL_free(ssl);};auto* bio=TLS::native_socket_bio(id);if(!bio)return 2;SSL_set_bio(ssl,bio,bio);auto deadline=ladybird_dross_clock()+15ull*1000000000;
    while(true){auto result=SSL_accept(ssl);if(result==1)break;if(!wait_ssl(ssl,result,id,deadline))return accepted?3:0;}
    if(!accepted){char byte;while(true){auto result=SSL_read(ssl,&byte,1);if(result>0)return 4;if(!wait_ssl(ssl,result,id,deadline))return 0;}}
    char request[4096];size_t used=0;while(used<sizeof(request)){auto result=SSL_read(ssl,request+used,sizeof(request)-used);if(result>0){used+=result;if(used>=4&&[&]{for(size_t i=0;i+4<=used;++i)if(!memcmp(request+i,"\r\n\r\n",4))return true;return false;}())break;continue;}if(!wait_ssl(ssl,result,id,deadline))return 5;}
    if(used==sizeof(request)||used<4||memcmp(request,"GET ",4))return 6;
    constexpr char response[]="HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nnative-curl";size_t sent=0;
    while(sent<sizeof(response)-1){auto result=SSL_write(ssl,response+sent,sizeof(response)-1-sent);if(result>0){sent+=result;continue;}if(!wait_ssl(ssl,result,id,deadline))return 7;}
    SSL_shutdown(ssl);return 0;
}
struct CurlBody{char bytes[64];size_t size;};
extern "C" int ladybird_network_curl(unsigned short port,int mode){
    if(curl_global_init(CURL_GLOBAL_DEFAULT))return 1;auto* curl=curl_easy_init();if(!curl)return 2;ScopeGuard free=[curl]{curl_easy_cleanup(curl);curl_global_cleanup();};
    char url[128];snprintf(url,sizeof(url),"%s://fixture.test:%u/acceptance",mode?"https":"http",port);CurlBody body{};
    curl_easy_setopt(curl,CURLOPT_URL,url);curl_easy_setopt(curl,CURLOPT_PROXY,"");curl_easy_setopt(curl,CURLOPT_TIMEOUT_MS,10000L);curl_easy_setopt(curl,CURLOPT_CAINFO,mode==2?"/wrong-ca.pem":"/test-ca.pem");
    curl_easy_setopt(curl,CURLOPT_WRITEDATA,&body);curl_easy_setopt(curl,CURLOPT_WRITEFUNCTION,+[](char* input,size_t size,size_t count,void* context)->size_t{auto& out=*static_cast<CurlBody*>(context);if(size&&count>SIZE_MAX/size)return 0;size_t n=size*count;if(n>sizeof(out.bytes)-out.size)return 0;memcpy(out.bytes+out.size,input,n);out.size+=n;return n;});
    auto result=curl_easy_perform(curl);if(mode==2)return result==CURLE_PEER_FAILED_VERIFICATION?0:3;
    if(result!=CURLE_OK){fprintf(stderr,"native curl: %d %s\n",result,curl_easy_strerror(result));return 4;}long status=0;curl_easy_getinfo(curl,CURLINFO_RESPONSE_CODE,&status);return status==200&&body.size==11&&!memcmp(body.bytes,"native-curl",11)?0:5;
}
extern "C" int ladybird_network_curl_wake(){
    auto* multi=curl_multi_init();if(!multi)return 1;ScopeGuard free=[multi]{curl_multi_cleanup(multi);};pthread_t thread;
    if(pthread_create(&thread,nullptr,+[](void* context)->void*{timespec duration{0,20000000};nanosleep(&duration,nullptr);auto result=curl_multi_wakeup(static_cast<CURLM*>(context));return reinterpret_cast<void*>(static_cast<uintptr_t>(result));},multi))return 2;
    auto start=ladybird_dross_clock();int events=0;auto result=curl_multi_poll(multi,nullptr,0,10000,&events);void* returned=nullptr;pthread_join(thread,&returned);return result==CURLM_OK&&!returned&&ladybird_dross_clock()-start<1000000000?0:3;
}
