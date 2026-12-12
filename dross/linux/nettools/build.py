#!/usr/bin/env python3
"""Builds the network tools for a Dross root: curl (HTTPS through mbedTLS), iperf3, OpenSSH's sftp-server (for scp and
sftp through Dropbear), and a BusyBox of network applets only (nslookup, ping, ping6, traceroute), static Linux programs from pinned upstream sources, compiled with zig for
the architecture's musl target. The root's own BusyBox, its shell, is left alone. tools/ship.py --net-tools puts them
on a running machine.

  usage: linux/nettools/build.py --arch aarch64|x86_64|riscv64|i586  -> target/nettools/ARCH/bin/{curl,iperf3,netbox,sftp-server}"""
import argparse, hashlib, os, re, shutil, subprocess, sys, tarfile, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
dross = here.parents[1]
sys.path.insert(0, str(dross / 'unix'))
from architecture import ARCHITECTURES
SOURCES = {
    # Checked against the published iperf-3.22.tar.gz.sha256.
    'iperf': ('3.22', 'https://downloads.es.net/pub/iperf/iperf-3.22.tar.gz',
              '1c0d0fb02c52626111d6e132db80edfbf27bbaff8bd9245df2a371dcb0b35a92'),
    # The same bytes from curl.se and from curl's GitHub release.
    'curl': ('8.23.0', 'https://curl.se/download/curl-8.23.0.tar.xz',
             '8dadd7d2536a314f982ad05a651b713f426bf7d02cc2c76cffb9796f2218e6c5'),
    # Checked against the release's mbedtls-3.6.7-sha256sum.txt.
    # The root's BusyBox (unix/build.py), configured with network applets only.
    'busybox': ('1.37.0', 'https://busybox.net/downloads/busybox-1.37.0.tar.bz2',
                '3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4'),
    # Only its sftp-server, which Dropbear runs for scp and sftp clients. The same bytes from cdn.openbsd.org and
    # ftp.openbsd.org.
    'openssh': ('10.6p2', 'https://cdn.openbsd.org/pub/OpenBSD/OpenSSH/portable/openssh-10.6p2.tar.gz',
                '9ae44872090cf2f06b3cf9ff147e7f16f309671340763ed2f99248398ae29d5b'),
    'mbedtls': ('3.6.7', 'https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-3.6.7/mbedtls-3.6.7.tar.bz2',
                'a7e8bcbec0e6f761b4af24f25677626b35f762f68eef79c08677a363212d11f6'),
}
# The network applets, as links to netbox in /usr/bin.
APPLETS = ['nslookup', 'ping', 'ping6', 'traceroute']
NETBOX_CONFIG = ['CONFIG_STATIC=y', 'CONFIG_FEATURE_IPV6=y', 'CONFIG_NSLOOKUP=y', 'CONFIG_FEATURE_NSLOOKUP_BIG=y',
                 'CONFIG_FEATURE_NSLOOKUP_LONG_OPTIONS=y', 'CONFIG_PING=y', 'CONFIG_PING6=y', 'CONFIG_FEATURE_FANCY_PING=y',
                 'CONFIG_TRACEROUTE=y', 'CONFIG_TRACEROUTE6=y', 'CONFIG_FEATURE_TRACEROUTE_VERBOSE=y',
                 'CONFIG_LONG_OPTS=y', 'CONFIG_SHOW_USAGE=y', 'CONFIG_FEATURE_VERBOSE_USAGE=y']
# Where curl looks for trusted roots. ship.py --net-tools puts Mozilla's roots there, as curl.se extracts them,
# when a root has none.
CA_BUNDLE = '/etc/ssl/certs/ca-certificates.crt'
CA_SOURCE = ('https://curl.se/ca/cacert-2026-11-05.pem',
             # The same as curl.se's published cacert-2026-11-05.pem.sha256.
             '427c064216761a1e72a8b30f0d954d08cb6e4435a82091fb865afd20c8497285')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--arch', choices=['aarch64', 'x86_64', 'riscv64', 'i586'], required=True)
    args = parser.parse_args()
    arch = args.arch
    architecture = ARCHITECTURES[arch]
    top = dross / 'target/nettools'
    cache, out = top / 'vendor-cache', top / arch
    src, prefix, bin_dir = out / 'src', out / 'prefix', out / 'bin'
    for d in (cache, src, prefix, bin_dir):
        d.mkdir(parents=True, exist_ok=True)
    jobs = str(min(os.cpu_count() or 2, 8))
    # unix/cc: zig cc for the architecture's CPU, without the GNU ld options BusyBox's link asks for and zig lacks,
    # and without a package's options that CPU cannot take.
    cc = str(dross / 'unix/cc')
    env = {**os.environ, 'CC': cc, 'DROSS_LINUX_ARCH': arch, 'AR': 'zig ar', 'RANLIB': 'zig ranlib', 'CFLAGS': '-O2',
           'LDFLAGS': '-static'}
    host = f'{arch}-linux-musl'

    def run(command, cwd, log):
        with open(out / log, 'w') as f:
            print('+', ' '.join(map(str, command)), flush=True)
            subprocess.run(list(map(str, command)), cwd=cwd, env=env, stdout=f, stderr=subprocess.STDOUT, check=True)

    def fetch(url, sha):
        archive = cache / url.rsplit('/', 1)[1]
        if not archive.exists():
            partial = archive.with_suffix('.part')
            # Some mirrors refuse a bare client now and then: name this one and try again.
            for attempt in range(3):
                try:
                    request = urllib.request.Request(url, headers={'User-Agent': 'dross-nettools'})
                    with urllib.request.urlopen(request, timeout=300) as response:
                        partial.write_bytes(response.read())
                    break
                except OSError as error:
                    if attempt == 2:
                        sys.exit(f'{url}: {error}')
            partial.replace(archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != sha:
            sys.exit(f'checksum mismatch: {archive}')
        return archive

    shutil.copy2(fetch(*CA_SOURCE), top / 'ca-certificates.crt')
    trees = {}
    for name, (version, url, sha) in SOURCES.items():
        archive = fetch(url, sha)
        tree = src / f'{name}-{version}'
        if not tree.exists():
            with tarfile.open(archive) as t:
                t.extractall(src, filter='data')
        trees[name] = tree

    # mbedTLS: its own makefiles build the three static libraries; curl links them from the prefix.
    tls = trees['mbedtls']
    if architecture.instruction_check:
        # AES-NI and VIA's PadLock, which mbedTLS chooses by CPUID, are instructions the architecture's oldest
        # machines lack, and its check refuses any in the program.
        header = tls / 'include/mbedtls/mbedtls_config.h'
        header.write_text(re.sub(r'^#define (MBEDTLS_AESNI_C|MBEDTLS_PADLOCK_C)$', r'//#define \1', header.read_text(),
                                 flags=re.M))
    run(['make', '-j', jobs, 'lib', f'CC={cc}', 'AR=zig ar', 'CFLAGS=-O2'], tls, 'mbedtls.log')
    (prefix / 'lib').mkdir(exist_ok=True)
    for lib in ['libmbedtls.a', 'libmbedx509.a', 'libmbedcrypto.a']:
        shutil.copy2(tls / 'library' / lib, prefix / 'lib' / lib)
    shutil.copytree(tls / 'include', prefix / 'include', dirs_exist_ok=True)

    curl = trees['curl']
    if not (curl / 'Makefile').exists():
        run(['./configure', f'--host={host}', '--disable-shared', '--enable-static', f'--with-mbedtls={prefix}',
             f'--with-ca-bundle={CA_BUNDLE}', '--without-libpsl', '--without-brotli', '--without-zstd',
             '--without-nghttp2', '--without-libidn2', '--without-zlib', '--disable-ldap', '--disable-docs',
             '--disable-manual', '--enable-ipv6'], curl, 'curl-configure.log')
    run(['make', '-j', jobs, 'curl_LDFLAGS=-all-static'], curl, 'curl-build.log')
    shutil.copy2(curl / 'src/curl', bin_dir / 'curl')

    iperf = trees['iperf']
    if not (iperf / 'Makefile').exists():
        run(['./configure', f'--host={host}', '--disable-shared', '--enable-static', '--without-openssl',
             '--without-sctp'], iperf, 'iperf-configure.log')
    run(['make', '-j', jobs, 'iperf3_LDFLAGS=-all-static'], iperf, 'iperf-build.log')
    shutil.copy2(iperf / 'src/iperf3', bin_dir / 'iperf3')

    box = trees['busybox']
    run(['make', 'allnoconfig', 'HOSTCC=cc'], box, 'netbox-config-base.log')
    config = (box / '.config').read_text()
    # A 32-bit BusyBox must be told that musl's off_t is 64 bits wide, as unix/build.py tells the root's.
    wanted = NETBOX_CONFIG + (['CONFIG_LFS=y'] if architecture.bits == 32 else [])
    for line in wanted:
        key = line.split('=', 1)[0]
        config = re.sub(rf'^(?:{key}=.*|# {key} is not set)$', line, config, flags=re.M)
    (box / '.config').write_text(config)
    subprocess.run(['make', 'oldconfig', 'HOSTCC=cc'], cwd=box, env=env, input='\n' * 10000, text=True, check=True,
                   stdout=subprocess.DEVNULL)
    enabled = (box / '.config').read_text()
    missing = [line for line in wanted if not re.search(rf'^{re.escape(line)}$', enabled, re.M)]
    if missing:
        sys.exit(f'BusyBox dropped {missing}')
    run(['make', '-j', jobs, 'HOSTCC=cc', f'CC={cc}', f'ARCH={arch}', 'AR=zig ar', 'SKIP_STRIP=y'], box,
        'netbox-build.log')
    shutil.copy2(box / 'busybox', bin_dir / 'netbox')

    ssh = trees['openssh']
    if not (ssh / 'Makefile').exists():
        run(['./configure', f'--host={host}', '--without-openssl', '--without-zlib', '--with-ldflags=-static',
             '--disable-lastlog', '--disable-utmp', '--disable-wtmp'], ssh, 'openssh-configure.log')
    run(['make', '-j', jobs, 'sftp-server'], ssh, 'openssh-build.log')
    shutil.copy2(ssh / 'sftp-server', bin_dir / 'sftp-server')

    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    names = ['curl', 'iperf3', 'netbox', 'sftp-server']
    # Before stripping, so that a report names the function.
    architecture.check_instructions({name: (bin_dir / name).read_bytes() for name in names})
    for name in names:
        path = bin_dir / name
        subprocess.run([objcopy, '--strip-all', path], check=True)
        data = path.read_bytes()
        architecture.check_elf(data, str(path))
        if not static_elf(data):
            sys.exit(f'{path}: not a static ELF')
        print(f'{path}: {len(data)} bytes, sha256 {hashlib.sha256(data).hexdigest()}')


def static_elf(data):
    """An ELF with no interpreter: it runs on a root with nothing but itself."""
    import struct
    if data[:4] != b'\x7fELF' or data[4] not in (1, 2):
        return False
    if data[4] == 2:
        phoff, = struct.unpack_from('<Q', data, 32)
        phentsize, phnum = struct.unpack_from('<HH', data, 54)
    else:
        phoff, = struct.unpack_from('<I', data, 28)
        phentsize, phnum = struct.unpack_from('<HH', data, 42)
    return all(struct.unpack_from('<I', data, phoff + i * phentsize)[0] != 3 for i in range(phnum))


if __name__ == '__main__':
    main()
