#include <LibTLS/NativeTLS.h>
#include <LibCore/File.h>
#include <LibTLS/native-network.h>
#include <LibCore/native.h>
#include <AK/ScopeGuard.h>
#include <openssl/bio.h>
#include <openssl/err.h>
#include <openssl/pem.h>
#include <openssl/ssl.h>
#include <errno.h>
#include <limits.h>

namespace TLS {
static int socket_read(BIO* bio, char* bytes, int length) {
    BIO_clear_retry_flags(bio);
    if(length<=0)return 0;
    auto id=static_cast<int>(reinterpret_cast<intptr_t>(BIO_get_data(bio)));
    auto result=ladybird_dross_socket_read(id,reinterpret_cast<uint8_t*>(bytes),length,false);
    if(result>=0)return result;
    errno=-result;
    if(errno==EAGAIN||errno==EINTR)BIO_set_retry_read(bio);
    return -1;
}
static int socket_write(BIO* bio, char const* bytes, int length) {
    BIO_clear_retry_flags(bio);
    if(length<=0)return 0;
    auto id=static_cast<int>(reinterpret_cast<intptr_t>(BIO_get_data(bio)));
    auto result=ladybird_dross_socket_write(id,reinterpret_cast<uint8_t const*>(bytes),length);
    if(result>=0)return result;
    errno=-result;
    if(errno==EAGAIN||errno==EINTR)BIO_set_retry_write(bio);
    return -1;
}
BIO* native_socket_bio(int id) {
    static BIO_METHOD* method=[] {
        auto* value=BIO_meth_new(BIO_TYPE_SOURCE_SINK|BIO_get_new_index(),"Dross native socket");
        if(!value)return static_cast<BIO_METHOD*>(nullptr);
        if(!BIO_meth_set_read(value,socket_read)||!BIO_meth_set_write(value,socket_write)
            ||!BIO_meth_set_create(value,[](BIO* bio){BIO_set_init(bio,1);return 1;})
            ||!BIO_meth_set_destroy(value,[](BIO*){return 1;})
            ||!BIO_meth_set_ctrl(value,[](BIO*,int command,long,void*)->long{return command==BIO_CTRL_FLUSH?1:0;})) {
            BIO_meth_free(value);return static_cast<BIO_METHOD*>(nullptr);
        }
        return value;
    }();
    if(!method||ladybird_dross_socket_type(id)!=1)return nullptr;
    auto* bio=BIO_new(method);if(bio)BIO_set_data(bio,reinterpret_cast<void*>(static_cast<intptr_t>(id)));
    return bio;
}
ErrorOr<void> native_wait_for_activity(int id, bool read, uint64_t deadline) {
    auto now=ladybird_dross_clock();if(now>=deadline)return Error::from_errno(ETIMEDOUT);
    auto remaining=(deadline-now+999999)/1000000;
    auto result=ladybird_dross_socket_wait(id,!read,static_cast<int>(min<uint64_t>(remaining,INT_MAX)));
    if(result<0)return Error::from_errno(-result);
    if(result==0)return Error::from_errno(ETIMEDOUT);
    return {};
}
ErrorOr<void> native_load_certificates(SSL_CTX* context,Optional<ByteString> const& path) {
    uint8_t const* data=nullptr;
    auto size=path.has_value()?0:ladybird_dross_ca_roots(&data);
    ByteBuffer bytes;
    if(!size){
        auto file=TRY(Core::File::open(path.value_or("/etc/ssl/certs/ca-certificates.crt"),Core::File::OpenMode::Read));
        auto file_size=TRY(file->size());
        if(file_size<=0||file_size>8*1024*1024)return Error::from_errno(EFBIG);
        bytes=TRY(ByteBuffer::create_uninitialized(file_size));
        TRY(file->read_until_filled(bytes));
        u8 extra;if(!TRY(file->read_some({&extra,1})).is_empty())return Error::from_errno(EFBIG);
        data=bytes.data();size=bytes.size();
    }
    auto* bio=BIO_new_mem_buf(data,size);
    if(!bio)return Error::from_errno(ENOMEM);
    ScopeGuard free_bio=[bio]{BIO_free(bio);};
    size_t count=0;
    while(auto* certificate=PEM_read_bio_X509_AUX(bio,nullptr,nullptr,nullptr)) {
        auto result=X509_STORE_add_cert(SSL_CTX_get_cert_store(context),certificate);
        X509_free(certificate);
        if(result!=1)return Error::from_string_literal("Failed loading a trusted certificate");
        ++count;
    }
    // PEM's final exhausted-input error is expected after at least one complete
    // certificate. Invalid base64, DER and other parse failures are rejected.
    auto error=ERR_peek_last_error();
    if(!count||ERR_GET_LIB(error)!=ERR_LIB_PEM||ERR_GET_REASON(error)!=PEM_R_NO_START_LINE)
        return Error::from_string_literal("Invalid trusted certificate file");
    ERR_clear_error();return {};
}
}
