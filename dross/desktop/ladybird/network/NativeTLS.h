#pragma once
#include <AK/Error.h>
#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <LibTLS/OpenSSLForward.h>
#include <stdint.h>
namespace TLS {
BIO* native_socket_bio(int);
ErrorOr<void> native_wait_for_activity(int, bool read, uint64_t deadline);
ErrorOr<void> native_load_certificates(SSL_CTX*, Optional<ByteString> const&);
}
