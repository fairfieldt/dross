Public test identity for the isolated loopback HTTP/TLS fixture.
The committed private key is deliberately public, belongs only to 127.0.0.1,
and must never be reused for a real service. Only ca.pem goes to the browser;
server-key.der stays in the bounded fixture server image. Certificate name,
chain and validity checks remain enabled. No user credential is involved.
