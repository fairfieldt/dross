#!/bin/sh
# Makes tls-suites-check's fixtures (src/bin/tls-suites-check.rs) in this directory, with OpenSSL 3.4 or later: for each
# key type a certificate authority (PEM, as oscar_tls::config takes roots) and a server certificate for check.test that
# it signed (DER), both valid 2025 to 2045; the server's key (PKCS#8 DER); and two signatures by those keys, which the
# check compares or verifies with ring: RSA PKCS#1 v1.5 with SHA-256 (deterministic) and ECDSA P-256 with SHA-256. The
# keys are for this check only.
set -eu
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dates='-not_before 20250101000000Z -not_after 20450101000000Z'
key() {
    case $1 in
        ecdsa-p256) openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 ;;
        ecdsa-p384) openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 ;;
        ed25519) openssl genpkey -algorithm ED25519 ;;
        rsa-2048) openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 ;;
    esac
}
digest() {
    case $1 in ecdsa-p384) echo -sha384 ;; ed25519) ;; *) echo -sha256 ;; esac
}
for kind in ecdsa-p256 ecdsa-p384 ed25519 rsa-2048; do
    key $kind > "$work/$kind-ca.key"
    key $kind > "$work/$kind-leaf.key"
    # shellcheck disable=SC2046,SC2086
    openssl req -x509 -new -key "$work/$kind-ca.key" $(digest $kind) -subj "/CN=tls-suites-check $kind CA" $dates \
        -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign' -out "$kind-ca.pem"
    # shellcheck disable=SC2046,SC2086
    openssl req -new -key "$work/$kind-leaf.key" -subj '/CN=check.test' -out "$work/$kind-leaf.csr"
    # shellcheck disable=SC2046,SC2086
    openssl x509 -req -in "$work/$kind-leaf.csr" -CA "$kind-ca.pem" -CAkey "$work/$kind-ca.key" $(digest $kind) $dates \
        -set_serial 2 -extfile /dev/stdin -outform DER -out "$kind-leaf.der" <<END
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
subjectAltName=DNS:check.test
END
    openssl pkcs8 -topk8 -nocrypt -in "$work/$kind-leaf.key" -outform DER -out "$kind-leaf.pk8"
done
printf 'tls-suites-check signs this' > "$work/message"
openssl dgst -sha256 -sign "$work/rsa-2048-leaf.key" -out rsa-2048-pkcs1-sha256.sig "$work/message"
openssl dgst -sha256 -sign "$work/ecdsa-p256-leaf.key" -out ecdsa-p256-sha256.sig "$work/message"
