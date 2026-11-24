#!/usr/bin/env python3
"""Build the pinned m1n1 and its proxy environment on the macOS development host."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shlex
import shutil
import subprocess
import sys
import urllib.request
from m1n1_rtc import patch_sources
from m1n1_guard import patch_sources as guard_sources, GUARD
from m1n1_symbols import base_offsets
from m1n1_chainload import patch_sources as chainload_sources, VERSION as ROLLBACK
from m1n1_chainload import patch_image_sources, ADT_VERSION
from m1n1_trial import patch_sources as trial_sources, VERSION as TRIAL
from m1n1_fastread import patch_sources as fastread_sources, VERSION as FASTREAD
from m1n1_installed import patch_sources as installed_sources, VERSION as INSTALLED, PRODUCT as INSTALLED_PRODUCT, GATE_MS, CLAIM_MS
from m1n1_loader import patch_sources as loader_sources, VERSION as LOADER

M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
LINUX = '067c5c24cef23d913b67eaaf71ae67e7169a6620'
ROOT = Path(__file__).resolve().parents[2]


def run(*args, **kwargs):
    return subprocess.run(list(map(str, args)), check=True, **kwargs)


def linux_file(path, attempts=8):
    """A file of the pinned Linux tree. A commit's files never change, so each is kept once per user
    (~/.cache/dross/linux-dt/REVISION/PATH); raw.githubusercontent.com answers a burst of requests with HTTP 429, so
    those and other transient failures are retried with backoff."""
    import time
    import urllib.error
    cache = Path(os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache') / 'dross/linux-dt' / LINUX / path
    if cache.is_file():
        return cache.read_bytes()
    url = f'https://raw.githubusercontent.com/torvalds/linux/{LINUX}/{path}'
    for attempt in range(attempts):
        try:
            data = urllib.request.urlopen(url, timeout=30).read()
            break
        except urllib.error.HTTPError as error:
            if error.code != 429 and error.code < 500 or attempt == attempts - 1:
                raise
            wait = int(error.headers.get('Retry-After') or 0) or 2 ** attempt
        except (urllib.error.URLError, TimeoutError):
            if attempt == attempts - 1:
                raise
            wait = 2 ** attempt
        time.sleep(min(wait, 60))
    cache.parent.mkdir(parents=True, exist_ok=True)
    partial = cache.with_name(cache.name + f'.{os.getpid()}.partial')
    partial.write_bytes(data)
    partial.replace(cache)
    return data


def build_dtb(out):
    source = out / 'vendor/linux-dt'
    top = Path('arch/arm64/boot/dts/apple/t8112-j413.dts')
    seen = set()

    def fetch(path):
        if path in seen:
            return
        seen.add(path)
        # All includes come from this pinned upstream tree; keep downloaded inputs in the build directory.
        data = linux_file(path)
        dest = source / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
        for bracket, name in re.findall(r'^\s*#include\s*([<"])([^>"]+)[>"]', data.decode(), re.M):
            fetch(Path('include') / name if bracket == '<' else path.parent / name)

    fetch(top)
    llvm = Path(subprocess.check_output(['brew', '--prefix', 'llvm'], text=True).strip())
    preprocessed = out / 't8112-j413.preprocessed.dts'
    dtb = out / 't8112-j413.dtb'
    run(llvm / 'bin/clang', '-E', '-P', '-nostdinc', '-undef', '-D__DTS__', '-x', 'assembler-with-cpp',
        '-I', source / 'include', source / top, '-o', preprocessed)
    input_nodes = Path(__file__).with_name('j413-input.dtsi')
    with preprocessed.open('a') as file:
        file.write('\n' + input_nodes.read_text())
    run('dtc', '-I', 'dts', '-O', 'dtb', '-o', dtb, preprocessed)
    return {'linux_revision': LINUX, 'dtb_sha256': hashlib.sha256(dtb.read_bytes()).hexdigest(),
            'dtb_inputs': sorted(map(str, seen)), 'input_nodes_sha256': hashlib.sha256(input_nodes.read_bytes()).hexdigest(), 'personalized': False}


def align_initrd_source(original):
    """The native payload reader leaves opaque initrds unaligned; Dross maps their frames."""
    old = '    kboot_set_initrd(p, size);'
    new = '    if ((u64)p & (SZ_16K - 1)) {\n        void *aligned = heapblock_alloc_aligned(size, SZ_16K);\n        memcpy(aligned, p, size);\n        kboot_set_initrd(aligned, size);\n    } else {\n        kboot_set_initrd(p, size);\n    }'
    if original.count(old) != 1:
        raise ValueError('Pinned native initrd loader changed')
    return original.replace(old, new)


def guard_symbols(source):
    # Offsets from m1n1's load base, not ELF addresses: m1n1.bin starts above ELF address 0 (m1n1_symbols).
    offsets = base_offsets(source / 'build', ['dross_ram_phase', 'wdt_dross_guard_ready'])
    phase, _ = offsets['dross_ram_phase']
    code, size = offsets['wdt_dross_guard_ready']
    return {'dross_ram_phase_offset': phase, 'dross_guard_code_offset': code, 'dross_guard_code_size': size}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--chainloading', action='store_true',
                        help='installed stage 1: m1n1 that can chainload a file from a FAT partition on the internal SSD')
    args = parser.parse_args()
    if platform.system() != 'Darwin' or platform.machine() != 'arm64':
        parser.error('This host setup currently supports Apple Silicon macOS.')
    for tool in ('git', 'make', 'magick', 'rustc', 'brew', 'dtc', 'fdtput'):
        if not shutil.which(tool):
            parser.error(f'Missing {tool}; see aarch64/apple/README.md.')
    out = args.out.resolve()
    if not (out.is_relative_to(ROOT / 'target') or out.is_relative_to(ROOT.parent / 'target')):
        parser.error('Output must be under this checkout target/.')
    # Rust rejects m1n1/rust nested below Dross's Cargo workspace. Keep its
    # self-contained source/build in the repository target, and expose the
    # historical host-tools path as an owned symlink for manifest consumers.
    cache = ROOT.parent / 'target/apple-host-source' / hashlib.sha256(str(out).encode()).hexdigest()[:16]
    source = cache / 'm1n1'
    exposed = out / 'vendor/m1n1'
    source.parent.mkdir(parents=True, exist_ok=True)
    exposed.parent.mkdir(parents=True, exist_ok=True)
    if exposed.exists() and not exposed.is_symlink():
        if source.exists():
            parser.error('Both source caches exist; use a fresh output directory.')
        shutil.move(exposed, source)
    if exposed.is_symlink() and exposed.resolve() != source.resolve():
        parser.error('Host source link points outside its owned cache.')
    if not exposed.exists() and not exposed.is_symlink():
        exposed.symlink_to(source)

    if not source.exists():
        run('git', 'init', source)
        run('git', '-C', source, 'remote', 'add', 'origin', 'https://github.com/AsahiLinux/m1n1.git')
        run('git', '-C', source, 'fetch', '--depth', '1', 'origin', M1N1)
        run('git', '-C', source, 'checkout', '--detach', M1N1)
        run('git', '-C', source, 'submodule', 'update', '--init', '--recursive', '--depth', '1')
    revision = subprocess.check_output(['git', '-C', str(source), 'rev-parse', 'HEAD'], text=True).strip()
    if revision != M1N1:
        parser.error(f'{source} is at {revision}; expected {M1N1}. Use a fresh output directory.')
    names = ('src/payload.c', 'src/kboot.c', 'src/smc.c', 'src/smc.h', 'src/wdt.c', 'src/wdt.h',
             'src/usb.c', 'src/usb.h', 'src/usb_dwc3.c', 'src/usb_dwc3.h', 'rust/src/chainload.rs',
             'src/nvme.c', 'src/nvme.h', 'rust/src/nvme.rs', 'src/chainload.c', 'proxyclient/tools/linux.py')
    run('git', '-C', source, 'diff', '--quiet', 'HEAD', '--', '.', *(':(exclude)' + name for name in names))
    originals = {name: subprocess.check_output(['git', '-C', source, 'show', 'HEAD:' + name], text=True) for name in names}
    patched_sources = patch_sources(originals)
    patched_sources['src/payload.c'] = align_initrd_source(originals['src/payload.c'])
    patched_sources = guard_sources(patched_sources)
    patched_sources = installed_sources(patched_sources)
    patched_sources = chainload_sources(patched_sources)
    patched_sources = fastread_sources(patched_sources)
    patched_sources = patch_image_sources(patched_sources)
    patched_sources = trial_sources(patched_sources)
    patched_sources = loader_sources(patched_sources)
    for name, text in patched_sources.items():
        path = source / name
        if path.read_text() not in (originals[name], text):
            parser.error('Unrelated loader modification: ' + name)
        path.write_text(text)
    payload_source = source / 'src/payload.c'
    venv = out / 'venv'
    if not (venv / 'bin/python').exists():
        run(sys.executable, '-m', 'venv', venv)
    python = venv / 'bin/python'
    run(python, '-m', 'pip', 'install', '--disable-pip-version-check', '-r', source / 'requirements.txt')
    # Homebrew LLVM can be installed without its separate lld package. Rust supplies the ELF linker we need.
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    linker = sysroot / 'lib/rustlib/aarch64-apple-darwin/bin/gcc-ld/ld.lld'
    if not linker.is_file():
        parser.error(f'Missing Rust ELF linker: {linker}')
    run('make', '-j4', f'LD={linker}', *(['CHAINLOADING=1'] if args.chainloading else []), cwd=source)
    proxy_env = dict(os.environ, LLDDIR=str(linker.parent) + '/', PYTHONPATH=str(source / 'proxyclient'))
    run(python, '-c', 'from m1n1.asm import ARMAsm; '
        'stub = ARMAsm("ldr x1, =0x8020bc800; br x1", 0x800000000); '
        'assert len(stub.data) >= 16; print("Proxy assembly/link check passed")', env=proxy_env)
    (out / 'host-tools.env').write_text('export LLDDIR=' + shlex.quote(proxy_env['LLDDIR']) + '\n')
    image = source / 'build/m1n1.bin'
    manifest = {
        'm1n1_revision': revision,
        'source_cache': str(source),
        'dross_initrd_alignment': 16384,
        'dross_ram_guard': GUARD,
        **guard_symbols(source),
        'dross_native_rtc': 'smc-clkm-pmic-offset-v1',
        'dross_installed_boot': INSTALLED,
        'dross_installed_product': INSTALLED_PRODUCT,
        'dross_installed_gate_ms': GATE_MS,
        'dross_installed_claim_ms': CLAIM_MS,
        'chainloading': args.chainloading,
        'dross_chainload_rollback': ROLLBACK,
        'dross_chainload_fastread': FASTREAD,
        'dross_chainload_adt': ADT_VERSION,
        'dross_chainload_trial': TRIAL,
        'dross_image_reservation': LOADER,
        'patched_sources': {name: hashlib.sha256((source / name).read_bytes()).hexdigest() for name in names},
        'payload_source_sha256': hashlib.sha256(payload_source.read_bytes()).hexdigest(),
        'm1n1_sha256': hashlib.sha256(image.read_bytes()).hexdigest(),
        'requirements_sha256': hashlib.sha256((source / 'requirements.txt').read_bytes()).hexdigest(),
        'python': str(python),
        'linker': str(linker),
        'proxy_linker_dir': proxy_env['LLDDIR'],
        **build_dtb(out),
    }
    (out / 'host-tools.json').write_text(json.dumps(manifest, indent=2) + '\n')
    run(python, source / 'proxyclient/tools/linux.py', '--help', env=proxy_env)
    print(f'Host tools ready: {out}')


if __name__ == '__main__':
    main()
