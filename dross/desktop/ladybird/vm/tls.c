/* Private TLS acceptance endpoint. Keys are created inside each isolated VM. */
#include <openssl/pem.h>
#include <openssl/ssl.h>
#include <openssl/x509v3.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
static SSL_CTX* context;
static BIO_METHOD* method;
static BIO* roots;
extern int ladybird_vm_read(void*, unsigned char*, int);
extern int ladybird_vm_write(void*, unsigned char const*, int);
extern uint32_t ladybird_vm_request_route(unsigned char const*, size_t);
static int read_bytes(BIO* bio, char* bytes, int length) { return ladybird_vm_read(BIO_get_data(bio), (unsigned char*)bytes, length); }
static int write_bytes(BIO* bio, char const* bytes, int length) { return ladybird_vm_write(BIO_get_data(bio), (unsigned char const*)bytes, length); }
static int create(BIO* bio)
{
    BIO_set_init(bio, 1);
    return 1;
}
static int destroy(BIO* bio)
{
    BIO_set_data(bio, NULL);
    BIO_set_init(bio, 0);
    return 1;
}
static long control(BIO* bio, int command, long argument, void* pointer)
{
    (void)bio;
    (void)argument;
    (void)pointer;
    return command == BIO_CTRL_FLUSH;
}
int ladybird_vm_tls_initialize(unsigned char const** bytes, size_t* length)
{
    EVP_PKEY* key = EVP_PKEY_Q_keygen(NULL, NULL, "ED25519");
    X509* cert = X509_new();
    if (!key || !cert || !X509_set_version(cert, 2) || !ASN1_INTEGER_set(X509_get_serialNumber(cert), 1)
        || !X509_gmtime_adj(X509_getm_notBefore(cert), -60) || !X509_gmtime_adj(X509_getm_notAfter(cert), 3600) || !X509_set_pubkey(cert, key))
        return 1;
    X509_NAME* name = X509_get_subject_name(cert);
    if (!X509_NAME_add_entry_by_txt(name, "CN", MBSTRING_ASC, (unsigned char const*)"fixture.test", -1, -1, 0) || !X509_set_issuer_name(cert, name))
        return 2;
    X509_EXTENSION* extension = X509V3_EXT_conf_nid(NULL, NULL, NID_subject_alt_name, "DNS:fixture.test");
    if (!extension || !X509_add_ext(cert, extension, -1) || !X509_sign(cert, key, NULL))
        return 3;
    X509_EXTENSION_free(extension);
    context = SSL_CTX_new(TLS_server_method());
    roots = BIO_new(BIO_s_mem());
    if (!context || !roots || !PEM_write_bio_X509(roots, cert) || !SSL_CTX_use_certificate(context, cert) || !SSL_CTX_use_PrivateKey(context, key))
        return 4;
    EVP_PKEY_free(key);
    X509_free(cert);
    method = BIO_meth_new(BIO_get_new_index() | BIO_TYPE_SOURCE_SINK, "native VM TCP");
    if (!method || !BIO_meth_set_read(method, read_bytes) || !BIO_meth_set_write(method, write_bytes)
        || !BIO_meth_set_create(method, create) || !BIO_meth_set_destroy(method, destroy) || !BIO_meth_set_ctrl(method, control))
        return 5;
    *length = BIO_get_mem_data(roots, bytes);
    return 0;
}
int ladybird_vm_tls_serve(void* stream, unsigned char const* response, size_t length, unsigned char const* download, size_t download_length)
{
    SSL* ssl = SSL_new(context);
    BIO* bio = BIO_new(method);
    if (!ssl || !bio) {
        SSL_free(ssl);
        BIO_free(bio);
        return 1;
    }
    BIO_set_data(bio, stream);
    SSL_set_bio(ssl, bio, bio);
    int result = 1;
    if (SSL_accept(ssl) != 1)
        goto done;
    char request[16384];
    size_t used = 0;
    int complete = 0;
    while (!complete && used < sizeof(request)) {
        int count = SSL_read(ssl, request + used, sizeof(request) - used);
        if (count <= 0)
            goto done;
        used += count;
        for (size_t i = 0; i + 4 <= used; ++i)
            if (!memcmp(request + i, "\r\n\r\n", 4)) {
                complete = 1;
                break;
            }
    }
    if (!complete)
        goto done;
    uint32_t route = ladybird_vm_request_route((unsigned char const*)request, used);
    static unsigned char const not_found[] = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    if (route == 2) {
        response = download;
        length = download_length;
    } else if (route != 1) {
        response = not_found;
        length = sizeof(not_found) - 1;
    }
    for (size_t sent = 0; sent < length;) {
        int count = SSL_write(ssl, response + sent, length - sent);
        if (count <= 0)
            goto done;
        sent += count;
    }
    SSL_shutdown(ssl);
    result = route == 1 ? 0 : route == 2 ? 3 : 2;
done:
    SSL_free(ssl);
    return result;
}
void ladybird_vm_tls_finish(void)
{
    SSL_CTX_free(context);
    BIO_free(roots);
    BIO_meth_free(method);
}
