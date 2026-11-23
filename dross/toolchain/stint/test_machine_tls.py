"""Private CA and server certificate for the native machine integration test."""
import json
from pathlib import Path
import subprocess


def create(root: Path) -> tuple[str, Path]:
    """Return the server's TLS TOML and the public CA to stage in the guest."""
    directory = root / "tls"
    directory.mkdir(mode=0o700)

    def openssl(*arguments):
        subprocess.run(["openssl", *arguments], cwd=directory, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    # The host API uses loopback and QEMU's guest uses the NAT gateway.
    (directory / "extensions.cnf").write_text(
        "basicConstraints=critical,CA:FALSE\n"
        "keyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\n"
        "subjectKeyIdentifier=hash\n"
        "authorityKeyIdentifier=keyid:always\n"
        "subjectAltName=IP:127.0.0.1,IP:10.0.2.2,DNS:controller.test\n"
    )
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "3",
            "-subj", "/CN=Oscar fixture CA", "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-addext", "subjectKeyIdentifier=hash",
            "-out", "ca.pem", "-keyout", "ca.key")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-sha256", "-subj", "/CN=Oscar fixture",
            "-out", "server.csr", "-keyout", "server.key")
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-set_serial", "1", "-days", "2", "-sha256", "-extfile", "extensions.cnf", "-out", "server.pem")
    cert = json.dumps(str((directory / "server.pem").resolve()))
    key = json.dumps(str((directory / "server.key").resolve()))
    return f"\n[tls]\ncert = {cert}\nkey = {key}\n", directory / "ca.pem"
