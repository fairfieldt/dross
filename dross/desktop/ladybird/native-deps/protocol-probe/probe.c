#include <nghttp2/nghttp2.h>
#include <nghttp3/nghttp3.h>
#include <ngtcp2/ngtcp2_crypto.h>
#include <ngtcp2/ngtcp2_crypto_ossl.h>
#include <openssl/evp.h>
#include <openssl/ssl.h>
#include <stdint.h>
#include <string.h>

#define CHECK(test) do { if (!(test)) return __LINE__; } while (0)
#define NV(name, value) { (uint8_t*)name, (uint8_t*)value, sizeof(name)-1, sizeof(value)-1, 0 }

int ladybird_protocol_probe(void)
{
    nghttp2_nv headers[] = { NV(":method", "GET"), NV(":path", "/native"), NV("x-native", "capability transport") };
    nghttp2_hd_deflater* deflater;
    nghttp2_hd_inflater* inflater;
    CHECK(nghttp2_hd_deflate_new(&deflater, 4096) == 0);
    CHECK(nghttp2_hd_inflate_new(&inflater) == 0);
    uint8_t encoded[1024];
    nghttp2_ssize length = nghttp2_hd_deflate_hd2(deflater, encoded, sizeof(encoded), headers, 3);
    CHECK(length > 0);
    size_t offset = 0, emitted = 0;
    for (unsigned steps = 0; steps < 16; ++steps) {
        nghttp2_nv field;
        int flags = 0;
        nghttp2_ssize used = nghttp2_hd_inflate_hd3(inflater, &field, &flags, encoded + offset, length - offset, 1);
        CHECK(used >= 0);
        offset += used;
        if (flags & NGHTTP2_HD_INFLATE_EMIT) {
            CHECK(emitted < 3);
            CHECK(field.namelen == headers[emitted].namelen && field.valuelen == headers[emitted].valuelen);
            CHECK(memcmp(field.name, headers[emitted].name, field.namelen) == 0);
            CHECK(memcmp(field.value, headers[emitted].value, field.valuelen) == 0);
            ++emitted;
        }
        if (flags & NGHTTP2_HD_INFLATE_FINAL) break;
        CHECK(used || (flags & NGHTTP2_HD_INFLATE_EMIT));
    }
    CHECK(emitted == 3 && offset == (size_t)length);
    CHECK(nghttp2_hd_inflate_end_headers(inflater) == 0);
    nghttp2_hd_inflate_del(inflater);
    nghttp2_hd_deflate_del(deflater);

    const nghttp3_mem* memory = nghttp3_mem_default();
    nghttp3_qpack_encoder* encoder;
    nghttp3_qpack_decoder* decoder;
    nghttp3_qpack_stream_context* stream;
    CHECK(nghttp3_qpack_encoder_new(&encoder, 4096, memory) == 0);
    CHECK(nghttp3_qpack_decoder_new(&decoder, 4096, 16, memory) == 0);
    CHECK(nghttp3_qpack_stream_context_new(&stream, 0, memory) == 0);
    nghttp3_qpack_encoder_set_max_dtable_capacity(encoder, 4096);
    nghttp3_qpack_encoder_set_max_blocked_streams(encoder, 16);
    nghttp3_nv qheaders[] = { NV(":method", "GET"), NV(":path", "/native"), NV("x-native", "capability transport") };
    nghttp3_buf prefix, body, instructions;
    nghttp3_buf_init(&prefix); nghttp3_buf_init(&body); nghttp3_buf_init(&instructions);
    CHECK(nghttp3_qpack_encoder_encode(encoder, &prefix, &body, &instructions, 0, qheaders, 3) == 0);
    size_t instruction_length = nghttp3_buf_len(&instructions);
    CHECK(instruction_length > 0);
    CHECK(nghttp3_qpack_decoder_read_encoder(decoder, instructions.pos, instruction_length) == (nghttp3_ssize)instruction_length);
    size_t prefix_length = nghttp3_buf_len(&prefix), body_length = nghttp3_buf_len(&body);
    CHECK(prefix_length + body_length <= sizeof(encoded));
    memcpy(encoded, prefix.pos, prefix_length);
    memcpy(encoded + prefix_length, body.pos, body_length);
    offset = emitted = 0;
    int final = 0;
    for (unsigned steps = 0; steps < 16; ++steps) {
        nghttp3_qpack_nv field;
        uint8_t flags = 0;
        nghttp3_ssize used = nghttp3_qpack_decoder_read_request(decoder, stream, &field, &flags, encoded + offset, prefix_length + body_length - offset, 1);
        CHECK(used >= 0 && !(flags & NGHTTP3_QPACK_DECODE_FLAG_BLOCKED));
        offset += used;
        if (flags & NGHTTP3_QPACK_DECODE_FLAG_EMIT) {
            CHECK(emitted < 3);
            nghttp3_vec name = nghttp3_rcbuf_get_buf(field.name), value = nghttp3_rcbuf_get_buf(field.value);
            CHECK(name.len == qheaders[emitted].namelen && value.len == qheaders[emitted].valuelen);
            CHECK(memcmp(name.base, qheaders[emitted].name, name.len) == 0);
            CHECK(memcmp(value.base, qheaders[emitted].value, value.len) == 0);
            nghttp3_rcbuf_decref(field.name); nghttp3_rcbuf_decref(field.value);
            ++emitted;
        }
        if (flags & NGHTTP3_QPACK_DECODE_FLAG_FINAL) { final = 1; break; }
        CHECK(used || (flags & NGHTTP3_QPACK_DECODE_FLAG_EMIT));
    }
    CHECK(final && emitted == 3 && offset == prefix_length + body_length);
    nghttp3_buf_free(&prefix, memory); nghttp3_buf_free(&body, memory); nghttp3_buf_free(&instructions, memory);
    nghttp3_qpack_stream_context_del(stream); nghttp3_qpack_decoder_del(decoder); nghttp3_qpack_encoder_del(encoder);

    uint8_t secret[22], salt[13], info[10], derived[42];
    memset(secret, 0x0b, sizeof(secret));
    for (unsigned i = 0; i < sizeof(salt); ++i) salt[i] = i;
    for (unsigned i = 0; i < sizeof(info); ++i) info[i] = 0xf0 + i;
    const uint8_t expected[] = { 0x3c,0xb2,0x5f,0x25,0xfa,0xac,0xd5,0x7a,0x90,0x43,0x4f,0x64,0xd0,0x36,0x2f,0x2a,0x2d,0x2d,0x0a,0x90,0xcf,0x1a,0x5a,0x4c,0x5d,0xb0,0x2d,0x56,0xec,0xc4,0xc5,0xbf,0x34,0x00,0x72,0x08,0xd5,0xb8,0x87,0x18,0x58,0x65 };
    ngtcp2_crypto_md digest;
    ngtcp2_crypto_md_init(&digest, (void*)EVP_sha256());
    CHECK(ngtcp2_crypto_hkdf(derived, sizeof(derived), &digest, secret, sizeof(secret), salt, sizeof(salt), info, sizeof(info)) == 0);
    CHECK(memcmp(derived, expected, sizeof(expected)) == 0);
    SSL_CTX* context = SSL_CTX_new(TLS_method());
    CHECK(context);
    SSL* session = SSL_new(context);
    CHECK(session);
    CHECK(ngtcp2_crypto_ossl_configure_client_session(session) == 0);
    SSL_free(session); SSL_CTX_free(context);
    return 0;
}
