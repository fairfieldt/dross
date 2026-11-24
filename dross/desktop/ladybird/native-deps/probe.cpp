#include <openssl/evp.h>
#include <openssl/rand.h>
#include <openssl/sha.h>
#include <openssl/ssl.h>
#include <openssl/x509v3.h>
#include <harfbuzz/hb.h>
#include <harfbuzz/hb-ot.h>
#include <png.h>
#include <libpsl.h>
#include <zstd.h>
#include <brotli/decode.h>
#include <brotli/encode.h>
#include <cstdio>
#include <cstring>
#include <vector>

static int tls_pair(SSL_CTX* client_context, SSL_CTX* server_context, bool trusted)
{
    auto* client = SSL_new(client_context);
    auto* server = SSL_new(server_context);
    BIO* client_bio = nullptr;
    BIO* server_bio = nullptr;
    if (!client || !server || BIO_new_bio_pair(&client_bio, 0, &server_bio, 0) != 1) return 21;
    SSL_set_bio(client, client_bio, client_bio);
    SSL_set_bio(server, server_bio, server_bio);
    SSL_set_connect_state(client);
    SSL_set_accept_state(server);
    if (SSL_set1_host(client, "ladybird.test") != 1) return 22;
    int result = 23;
    for (int iteration = 0; iteration < 1000; ++iteration) {
        for (auto* session : { client, server }) {
            if (SSL_is_init_finished(session)) continue;
            int status = SSL_do_handshake(session);
            if (status == 1) continue;
            int error = SSL_get_error(session, status);
            if (error != SSL_ERROR_WANT_READ && error != SSL_ERROR_WANT_WRITE) {
                result = !trusted && session == client && SSL_get_verify_result(client) != X509_V_OK ? 0 : 24;
                goto finished;
            }
        }
        if (SSL_is_init_finished(client) && SSL_is_init_finished(server)) {
            if (!trusted || SSL_get_verify_result(client) != X509_V_OK || SSL_version(client) != TLS1_3_VERSION) {
                result = 25;
                break;
            }
            constexpr char message[] = "native Oscar TLS";
            char reply[64] {};
            size_t written = 0, received = 0;
            if (SSL_write_ex(client, message, sizeof(message), &written) != 1 || written != sizeof(message)
                || SSL_read_ex(server, reply, sizeof(reply), &received) != 1 || received != sizeof(message)
                || std::memcmp(message, reply, received) != 0) result = 26;
            else result = 0;
            break;
        }
    }
finished:
    SSL_free(client);
    SSL_free(server);
    return result;
}

extern "C" int ladybird_dependencies_probe(void const* font_data, size_t font_size)
{
    unsigned char random_a[32] {}, random_b[32] {};
    if (RAND_bytes(random_a, sizeof(random_a)) != 1 || RAND_bytes(random_b, sizeof(random_b)) != 1
        || std::memcmp(random_a, random_b, sizeof(random_a)) == 0) return 1;
    unsigned char digest[32];
    SHA256(reinterpret_cast<unsigned char const*>("abc"), 3, digest);
    constexpr unsigned char expected[] = {0xba,0x78,0x16,0xbf,0x8f,0x01,0xcf,0xea,0x41,0x41,0x40,0xde,0x5d,0xae,0x22,0x23,
        0xb0,0x03,0x61,0xa3,0x96,0x17,0x7a,0x9c,0xb4,0x10,0xff,0x61,0xf2,0x00,0x15,0xad};
    if (std::memcmp(digest, expected, 32) != 0) return 2;
    auto* key = EVP_PKEY_Q_keygen(nullptr, nullptr, "EC", "P-256");
    auto* certificate = X509_new();
    if (!key || !certificate || !X509_set_version(certificate, 2) || !ASN1_INTEGER_set(X509_get_serialNumber(certificate), 1)
        || !X509_gmtime_adj(X509_getm_notBefore(certificate), -60) || !X509_gmtime_adj(X509_getm_notAfter(certificate), 3600)
        || !X509_set_pubkey(certificate, key)) return 3;
    auto* name = X509_get_subject_name(certificate);
    if (!X509_NAME_add_entry_by_txt(name, "CN", MBSTRING_ASC, reinterpret_cast<unsigned char const*>("ladybird.test"), -1, -1, 0)
        || !X509_set_issuer_name(certificate, name)) return 4;
    auto* extension = X509V3_EXT_conf_nid(nullptr, nullptr, NID_subject_alt_name, const_cast<char*>("DNS:ladybird.test"));
    if (!extension || !X509_add_ext(certificate, extension, -1) || !X509_sign(certificate, key, EVP_sha256())) return 5;
    X509_EXTENSION_free(extension);
    auto* server = SSL_CTX_new(TLS_server_method());
    auto* client = SSL_CTX_new(TLS_client_method());
    auto* untrusted = SSL_CTX_new(TLS_client_method());
    if (!server || !client || !untrusted || !SSL_CTX_set_min_proto_version(server, TLS1_3_VERSION)
        || !SSL_CTX_use_certificate(server, certificate) || !SSL_CTX_use_PrivateKey(server, key)
        || !X509_STORE_add_cert(SSL_CTX_get_cert_store(client), certificate)) return 6;
    SSL_CTX_set_verify(client, SSL_VERIFY_PEER, nullptr);
    SSL_CTX_set_verify(untrusted, SSL_VERIFY_PEER, nullptr);
    int result = tls_pair(client, server, true);
    if (!result) result = tls_pair(untrusted, server, false);
    SSL_CTX_free(untrusted);
    SSL_CTX_free(client);
    SSL_CTX_free(server);
    X509_free(certificate);
    EVP_PKEY_free(key);
    if (result) return result;
    std::puts("native-deps: OpenSSL TLS1.3 trusted handshake and untrusted rejection passed");
    auto* suffixes = psl_builtin();
    auto* domain = psl_registrable_domain(suffixes, "www.example.co.uk");
    if (!suffixes || !domain || std::strcmp(domain, "example.co.uk")
        || !psl_is_public_suffix(suffixes, "co.uk") || !psl_is_public_suffix(suffixes, "github.io")
        || psl_is_public_suffix(suffixes, "example.co.uk")) return 27;

    auto* blob = hb_blob_create(static_cast<char const*>(font_data), font_size, HB_MEMORY_MODE_READONLY, nullptr, nullptr);
    auto* face = hb_face_create(blob, 0);
    auto* font = hb_font_create(face);
    hb_ot_font_set_funcs(font);
    auto* buffer = hb_buffer_create();
    hb_buffer_add_utf8(buffer, "office", -1, 0, -1);
    hb_buffer_guess_segment_properties(buffer);
    hb_shape(font, buffer, nullptr, 0);
    unsigned glyph_count = 0;
    auto* glyphs = hb_buffer_get_glyph_infos(buffer, &glyph_count);
    if (glyph_count < 3 || glyph_count >= 6) return 30;
    for (unsigned index = 0; index < glyph_count; ++index) if (!glyphs[index].codepoint) return 31;
    hb_buffer_destroy(buffer);
    hb_font_destroy(font);
    hb_face_destroy(face);
    hb_blob_destroy(blob);

    constexpr unsigned char message[] = "The native Ladybird engine compresses and decodes its own bytes.";
    unsigned char compressed[1024] {}, restored[1024] {};
    size_t size = ZSTD_compress(compressed, sizeof(compressed), message, sizeof(message), 3);
    if (ZSTD_isError(size) || ZSTD_decompress(restored, sizeof(restored), compressed, size) != sizeof(message)
        || std::memcmp(message, restored, sizeof(message))) return 32;
    size = sizeof(compressed);
    size_t restored_size = sizeof(restored);
    if (!BrotliEncoderCompress(4, BROTLI_DEFAULT_WINDOW, BROTLI_MODE_GENERIC, sizeof(message), message, &size, compressed)
        || BrotliDecoderDecompress(size, compressed, &restored_size, restored) != BROTLI_DECODER_RESULT_SUCCESS
        || restored_size != sizeof(message) || std::memcmp(message, restored, sizeof(message))) return 33;

    png_image png {};
    png.version = PNG_IMAGE_VERSION;
    png.width = 2;
    png.height = 2;
    png.format = PNG_FORMAT_RGBA;
    unsigned char pixels[] = {255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,255};
    png_alloc_size_t png_size = sizeof(compressed);
    if (!png_image_write_to_memory(&png, compressed, &png_size, 0, pixels, 0, nullptr)) return 34;
    png_image_free(&png);
    png = {};
    png.version = PNG_IMAGE_VERSION;
    if (!png_image_begin_read_from_memory(&png, compressed, png_size)) return 35;
    png.format = PNG_FORMAT_RGBA;
    if (!png_image_finish_read(&png, nullptr, restored, 0, nullptr) || std::memcmp(pixels, restored, sizeof(pixels))) return 36;
    png_image_free(&png);
    OPENSSL_cleanup();
    return 0;
}
