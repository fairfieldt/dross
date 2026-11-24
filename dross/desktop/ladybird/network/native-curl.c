#define LADYBIRD_CURL_IMPLEMENTATION
#include "native-curl.h"
#include "native-network.h"
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
static int result(int code){if(code<0){errno=-code;return -1;}return code;}
static ssize_t count_result(intptr_t count){if(count<0){errno=-count;return -1;}return count;}
static int decode(struct sockaddr const* source,socklen_t length,struct LadybirdDrossAddress* out){
    if(!source){errno=EINVAL;return -1;}memset(out,0,sizeof(*out));
    if(source->sa_family==AF_INET&&length>=sizeof(struct sockaddr_in)){struct sockaddr_in const* a=(void const*)source;out->family=4;out->port=ntohs(a->sin_port);memcpy(out->bytes,&a->sin_addr,4);}
    else if(source->sa_family==AF_INET6&&length>=sizeof(struct sockaddr_in6)){struct sockaddr_in6 const* a=(void const*)source;out->family=6;out->port=ntohs(a->sin6_port);out->scope=a->sin6_scope_id;memcpy(out->bytes,&a->sin6_addr,16);}
    else{errno=EAFNOSUPPORT;return -1;}return 0;
}
static int encode(struct LadybirdDrossAddress const* source,struct sockaddr* target,socklen_t* length){
    if(!length||!target){errno=EINVAL;return -1;}struct sockaddr_storage storage;memset(&storage,0,sizeof(storage));socklen_t size;
    if(source->family==4){struct sockaddr_in* a=(void*)&storage;a->sin_family=AF_INET;a->sin_port=htons(source->port);memcpy(&a->sin_addr,source->bytes,4);size=sizeof(*a);}
    else if(source->family==6){struct sockaddr_in6* a=(void*)&storage;a->sin6_family=AF_INET6;a->sin6_port=htons(source->port);a->sin6_scope_id=source->scope;memcpy(&a->sin6_addr,source->bytes,16);size=sizeof(*a);}
    else{errno=EAFNOSUPPORT;return -1;}memcpy(target,&storage,*length<size?*length:size);*length=size;return 0;
}
int ladybird_curl_socket(int family,int type,int protocol){
    type&=~(SOCK_NONBLOCK|SOCK_CLOEXEC);
    if(type!=SOCK_STREAM&&type!=SOCK_DGRAM){errno=EPROTONOSUPPORT;return -1;}
    if(protocol&&protocol!=(type==SOCK_STREAM?IPPROTO_TCP:IPPROTO_UDP)){errno=EPROTONOSUPPORT;return -1;}
    return result(ladybird_dross_socket_create(family==AF_INET?4:family==AF_INET6?6:0,type==SOCK_DGRAM));
}
int ladybird_curl_connect(int id,struct sockaddr const* a,socklen_t n){struct LadybirdDrossAddress address;if(decode(a,n,&address))return -1;return result(ladybird_dross_socket_start(id,&address));}
int ladybird_curl_bind(int id,struct sockaddr const* a,socklen_t n){struct LadybirdDrossAddress address;if(decode(a,n,&address))return -1;return result(ladybird_dross_socket_bind(id,&address));}
int ladybird_curl_listen(int id,int backlog){if(backlog<0){errno=EINVAL;return -1;}return result(ladybird_dross_socket_listen(id));}
int ladybird_curl_accept(int id,struct sockaddr* a,socklen_t* n){struct LadybirdDrossAddress address;int accepted=result(ladybird_dross_socket_accept(id,&address));if(accepted>=0&&a&&encode(&address,a,n)){ladybird_dross_socket_close(accepted);return -1;}return accepted;}
static int address(int id,bool peer,struct sockaddr* a,socklen_t* n){struct LadybirdDrossAddress value;if(result(ladybird_dross_socket_address(id,peer,&value)))return -1;return encode(&value,a,n);}
int ladybird_curl_getsockname(int id,struct sockaddr* a,socklen_t* n){return address(id,false,a,n);}
int ladybird_curl_getpeername(int id,struct sockaddr* a,socklen_t* n){return address(id,true,a,n);}
int ladybird_curl_getsockopt(int id,int level,int option,void* output,socklen_t* size){
    if(!output||!size||*size<sizeof(int)){errno=EINVAL;return -1;}int value;
    if(level==SOL_SOCKET&&option==SO_ERROR){value=ladybird_dross_socket_error(id);if(value<0)return result(value);}
    else if(level==SOL_SOCKET&&option==SO_TYPE){value=ladybird_dross_socket_type(id);if(value<0)return result(value);value=value==1?SOCK_STREAM:SOCK_DGRAM;}
    else{errno=ENOPROTOOPT;return -1;}memcpy(output,&value,sizeof(value));*size=sizeof(value);return 0;
}
int ladybird_curl_setsockopt(int id,int level,int option,void const* input,socklen_t size){
    if(!input||size<sizeof(int)){errno=EINVAL;return -1;}int value;memcpy(&value,input,sizeof(value));int native=0;
    if(level==IPPROTO_TCP){switch(option){case TCP_NODELAY:native=1;break;case TCP_KEEPIDLE:native=3;break;case TCP_KEEPINTVL:native=4;break;case TCP_KEEPCNT:native=5;break;}}
    else if(level==SOL_SOCKET){switch(option){case SO_KEEPALIVE:native=2;break;case SO_BROADCAST:native=7;break;}}
    else if(level==IPPROTO_IP&&option==IP_TTL)native=6;
    if(!native){errno=ENOPROTOOPT;return -1;}if(value<0){errno=EINVAL;return -1;}return result(ladybird_dross_socket_option(id,native,value));
}
ssize_t ladybird_curl_recv(int id,void* bytes,size_t size,int flags){if(flags&~(MSG_PEEK|MSG_DONTWAIT)){errno=EOPNOTSUPP;return -1;}return count_result(ladybird_dross_socket_read(id,bytes,size,flags&MSG_PEEK));}
ssize_t ladybird_curl_send(int id,void const* bytes,size_t size,int flags){if(flags&~(MSG_NOSIGNAL|MSG_DONTWAIT)){errno=EOPNOTSUPP;return -1;}return count_result(ladybird_dross_socket_write(id,bytes,size));}
ssize_t ladybird_curl_recvfrom(int id,void* bytes,size_t size,int flags,struct sockaddr* a,socklen_t* n){if(flags&~(MSG_PEEK|MSG_DONTWAIT)){errno=EOPNOTSUPP;return -1;}struct LadybirdDrossAddress peer;ssize_t count=count_result(ladybird_dross_socket_receive_from(id,bytes,size,flags&MSG_PEEK,&peer));if(count>=0&&a&&encode(&peer,a,n))return -1;return count;}
ssize_t ladybird_curl_sendto(int id,void const* bytes,size_t size,int flags,struct sockaddr const* a,socklen_t n){if(!a)return ladybird_curl_send(id,bytes,size,flags);if(flags&~(MSG_NOSIGNAL|MSG_DONTWAIT)){errno=EOPNOTSUPP;return -1;}struct LadybirdDrossAddress peer;if(decode(a,n,&peer))return -1;return count_result(ladybird_dross_socket_send_to(id,bytes,size,&peer));}
int ladybird_curl_close(int id){return result(ladybird_dross_socket_close(id));}
int ladybird_curl_nonblock(int id,int nonblocking){return result(ladybird_dross_socket_blocking(id,!nonblocking));}
int ladybird_curl_shutdown(int id,int how){return result(ladybird_dross_socket_shutdown(id,how));}
int ladybird_curl_poll(struct pollfd* fds,nfds_t count,int timeout){
    if(count>4096||(!fds&&count)){errno=EINVAL;return -1;}struct LadybirdDrossPoll* native=calloc(count?count:1,sizeof(*native));if(!native){errno=ENOMEM;return -1;}
    for(size_t i=0;i<count;i++){native[i].socket=fds[i].fd;native[i].events=((fds[i].events&(POLLIN|POLLRDNORM|POLLRDBAND|POLLPRI))?1:0)|((fds[i].events&(POLLOUT|POLLWRNORM))?4:0);}
    int code=result(ladybird_dross_socket_poll(native,count,timeout));
    for(size_t i=0;i<count;i++){unsigned flags=native[i].result;fds[i].revents=((flags&1)?POLLIN:0)|((flags&4)?POLLOUT:0)|((flags&8)?POLLERR:0)|((flags&16)?POLLHUP:0)|((flags&32)?POLLNVAL:0);}
    free(native);return code;
}
int ladybird_curl_select(int maximum,fd_set* read,fd_set* write,fd_set* errors,struct timeval* timeout){
    if(maximum<0||maximum>FD_SETSIZE){errno=EINVAL;return -1;}struct pollfd fds[FD_SETSIZE];size_t count=0;
    for(int i=0;i<maximum;i++){short flags=((read&&FD_ISSET(i,read))?POLLIN:0)|((write&&FD_ISSET(i,write))?POLLOUT:0)|((errors&&FD_ISSET(i,errors))?POLLPRI:0);if(flags)fds[count++]=(struct pollfd){.fd=i,.events=flags};}
    if(timeout&&(timeout->tv_sec<0||timeout->tv_usec<0||timeout->tv_usec>=1000000)){errno=EINVAL;return -1;}int ms=-1;if(timeout){uint64_t value=(uint64_t)timeout->tv_sec*1000+(timeout->tv_usec+999)/1000;ms=value>INT_MAX?INT_MAX:value;}
    int code=ladybird_curl_poll(fds,count,ms);if(code<0)return code;if(read)FD_ZERO(read);if(write)FD_ZERO(write);if(errors)FD_ZERO(errors);int found=0;
    for(size_t i=0;i<count;i++){if(fds[i].revents&POLLNVAL){errno=EBADF;return -1;}if(read&&(fds[i].events&POLLIN)&&(fds[i].revents&(POLLIN|POLLHUP|POLLERR))){FD_SET(fds[i].fd,read);found++;}if(write&&(fds[i].events&POLLOUT)&&(fds[i].revents&(POLLOUT|POLLHUP|POLLERR))){FD_SET(fds[i].fd,write);found++;}if(errors&&(fds[i].events&POLLPRI)&&(fds[i].revents&POLLPRI)){FD_SET(fds[i].fd,errors);found++;}}
    return found;
}
struct resolve_state{struct addrinfo* first;struct addrinfo** next;uint16_t port;int type,protocol,flags,error;};
static void resolved(void* state,struct LadybirdDrossAddress const* input){struct resolve_state* s=state;if(s->error)return;struct addrinfo* a=calloc(1,sizeof(*a)+sizeof(struct sockaddr_storage));if(!a){s->error=EAI_MEMORY;return;}a->ai_addr=(void*)(a+1);a->ai_addrlen=sizeof(struct sockaddr_storage);struct LadybirdDrossAddress value=*input;value.port=s->port;if(encode(&value,a->ai_addr,&a->ai_addrlen)){free(a);s->error=EAI_FAMILY;return;}a->ai_family=input->family==4?AF_INET:AF_INET6;a->ai_socktype=s->type;a->ai_protocol=s->protocol;a->ai_flags=s->flags;*s->next=a;s->next=&a->ai_next;}
void ladybird_curl_freeaddrinfo(struct addrinfo* address){while(address){struct addrinfo* next=address->ai_next;free(address);address=next;}}
int ladybird_curl_getaddrinfo(char const* host,char const* service,struct addrinfo const* hints,struct addrinfo** output){
    if(!output)return EAI_FAIL;*output=NULL;unsigned long port=0;if(service){char* end;port=strtoul(service,&end,10);if(!*service||*end||port>65535)return EAI_SERVICE;}
    int family=hints?hints->ai_family:AF_UNSPEC;if(family!=AF_UNSPEC&&family!=AF_INET&&family!=AF_INET6)return EAI_FAMILY;
    int type=hints?hints->ai_socktype:SOCK_STREAM;if(type!=0&&type!=SOCK_STREAM&&type!=SOCK_DGRAM)return EAI_SOCKTYPE;
    struct resolve_state s={.port=port,.type=type,.protocol=hints?hints->ai_protocol:0,.flags=hints?hints->ai_flags:0};s.next=&s.first;
    if(!host){struct LadybirdDrossAddress a={.family=family==AF_INET6?6:4};if(!(s.flags&AI_PASSIVE)){if(a.family==4){a.bytes[0]=127;a.bytes[3]=1;}else a.bytes[15]=1;}resolved(&s,&a);}
    else {int code=ladybird_dross_resolve((uint8_t const*)host,strlen(host),family==AF_INET?4:family==AF_INET6?6:0,&s,resolved);if(code<0){ladybird_curl_freeaddrinfo(s.first);return code==-12?EAI_MEMORY:EAI_NONAME;}}
    if(s.error){ladybird_curl_freeaddrinfo(s.first);return s.error;}if(!s.first)return EAI_NONAME;*output=s.first;return 0;
}

#include <openssl/pem.h>
#include <openssl/err.h>
#include <dross/native_file.h>
int ladybird_curl_load_certificates(X509_STORE* store,char const* path){
    FILE* file=fopen(path,"rb");if(!file)return 0;struct dross_file_info info;
    if(dross_file_get_info(file,&info)||!info.size||info.size>8*1024*1024){fclose(file);return 0;}
    unsigned char* bytes=malloc((size_t)info.size);if(!bytes){fclose(file);return 0;}
    size_t used=fread(bytes,1,(size_t)info.size,file);int extra=fgetc(file);bool failed=ferror(file);fclose(file);
    if(failed||used!=info.size||extra!=EOF){free(bytes);return 0;}BIO* bio=BIO_new_mem_buf(bytes,(int)used);if(!bio){free(bytes);return 0;}unsigned loaded=0;int ok=1;X509* certificate;
    ERR_clear_error();while((certificate=PEM_read_bio_X509_AUX(bio,NULL,NULL,NULL))){ok=X509_STORE_add_cert(store,certificate);X509_free(certificate);if(!ok)break;++loaded;}
    unsigned long error=ERR_peek_last_error();ok=ok&&loaded&&ERR_GET_LIB(error)==ERR_LIB_PEM&&ERR_GET_REASON(error)==PEM_R_NO_START_LINE;ERR_clear_error();BIO_free(bio);free(bytes);return ok;
}
