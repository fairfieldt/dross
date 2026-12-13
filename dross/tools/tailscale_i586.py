"""Build the stock Tailscale multicall program for a Pentium MMX Linux ABI."""
import json
import os
from pathlib import Path
import subprocess
import tarfile
from tempfile import TemporaryDirectory

import pinned

HERE = Path(__file__).resolve().parent
# From go.dev/dl; these are the Dross Linux and macOS build hosts.
TOOLCHAINS = {
    ('Linux', 'x86_64'): ('linux-amd64', '65efbc80fdc1fa2cd2631cad5b481777a68e8725f34e89f50fc6ac714e379b40'),
    ('Darwin', 'arm64'): ('darwin-arm64', 'dd3908cf20959d798c1e06ebe5b72213f0505ce01373b40ce3110975a6cd99c2'),
}
VERSION = '1.104.5'
COMMIT = '73a48057aaf5f60e4f770b398e9b7af576b01dbe'
# Verified on first download by sum.golang.org; also in linux/tailnet/go.sum.
SUM = 'h1:TLemRww20+bcQ0FEVTTZ7yMtVDZ4pOpSCL86Oo9g3mA='
MOD_SUM = 'h1:Hq4zB8UpaxMW1fvqO30CLVQo3A7Ith0t9MnvEyiuoSA='
BINARY_SHA256 = '82193fe903d16cf4475dc6c8f163c8ffb5340b05cc03db0d610ae581ea4b7395'
FEATURES = 'cli,osrouter,dns,bakedroots,nattraversal,ipnbus'


def build(work: Path) -> Path:
    """Return the checked tailscaled ELF (also invoked as tailscale). Does not install or run it."""
    work = Path(work).resolve()
    work.mkdir(parents=True, exist_ok=True)
    binary = work / 'tailscaled'
    if binary.is_file() and pinned.file_sha256(binary) == BINARY_SHA256:
        return binary
    host, sha = TOOLCHAINS[(os.uname().sysname, os.uname().machine)]
    archive = f'go1.27.3.{host}.tar.gz'
    with TemporaryDirectory(dir=work) as scratch:
        temp = Path(scratch)
        toolchain = pinned.fetch(f'https://dl.google.com/go/{archive}', sha, temp / archive)
        with tarfile.open(toolchain) as packed:
            packed.extractall(temp, filter='data')
        # Populate a read-only file proxy with just the modules used by this build and
        # the host-side featuretags helper. No Go command can fall back to a network fetch.
        proxy = temp / 'proxy'
        for line in (HERE / 'tailscale_i586.lock').read_text().splitlines():
            if line.startswith('#'):
                continue
            name, mod, zip_sha = line.split()
            for suffix, digest in [('.mod', mod), ('.zip', zip_sha)]:
                path = name + suffix
                pinned.fetch('https://proxy.golang.org/' + path, digest, proxy / path)
            # The proxy protocol only needs Version here; Origin is optional, mutable
            # server metadata, not source. Derive the version from the locked filename.
            (proxy / (name + '.info')).write_text(json.dumps({'Version': name.split('/@v/')[1]}))
        go = temp / 'go/bin/go'
        env = {
            'PATH': os.defpath, 'HOME': str(temp), 'GOPATH': str(temp / 'gopath'),
            'GOCACHE': str(temp / 'gocache'), 'GOPROXY': proxy.as_uri(), 'GOAUTH': 'off',
            'GOSUMDB': 'off', 'GOENV': 'off', 'GOWORK': 'off', 'GOTOOLCHAIN': 'local',
            'CGO_ENABLED': '0', 'GOFLAGS': '-mod=readonly -modcacherw', 'GOTELEMETRY': 'off',
        }
        module = json.loads(subprocess.check_output([go, 'mod', 'download', '-json', f'tailscale.com@v{VERSION}'],
                                                    cwd=temp, env=env))
        if (module['Sum'], module['GoModSum']) != (SUM, MOD_SUM):
            raise ValueError('Tailscale module differs from the checked release')
        src = module['Dir']  # Dependencies checked by Go against this exact release's go.sum.
        tags = subprocess.check_output([go, 'run', './cmd/featuretags', '--min', '--add', FEATURES],
                                       cwd=src, env=env, text=True).strip()
        flags = (f'-s -w -buildid= -X tailscale.com/version.shortStamp={VERSION} '
                 f'-X tailscale.com/version.longStamp={VERSION} -X tailscale.com/version.gitCommitStamp={COMMIT}')
        output = temp / 'tailscaled'
        subprocess.run([go, 'build', '-trimpath', '-buildvcs=false', '-tags', 'purego,netgo,osusergo,' + tags,
                        '-ldflags', flags, '-o', output, './cmd/tailscaled'], cwd=src, check=True,
                       env={**env, 'GOOS': 'linux', 'GOARCH': '386', 'GO386': 'softfloat'})
        digest = pinned.file_sha256(output)
        if digest != BINARY_SHA256:
            raise ValueError(f'tailscaled: expected {BINARY_SHA256}, got {digest}')
        output.replace(binary)
    return binary
