#!/usr/bin/env python3
"""Build the Crusoe TM5800 Quadra 800 runtime ELF from the pinned source archive and the shared q800 image.

`cargo xtask image vaio-q800` builds the ordinary shared 68040 image (kernel.elf + boot.bundle) with
`m68k/build-shared.sh`, then calls this script.  The companion runtime source is a pinned declared input
(platforms.toml `[inputs.crusoe-runtime]`, unpacked through tools/pinned.py); no other checkout, git revision or
machine path is read.

The build passes the runtime builder only the *size* of the existing D:/dross/quadra-dross.hda fixture: a sparse
local size copy is made under a temporary directory, never the guest data file, and its content is never embedded.
The ELF arms the ALi M7101 watchdog explicitly in its loader (`--wdt-sec`): GRUB's `setpci` `wdt` path is not the
bound of record (a missing bit 25 write does not enable the reset).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

DROSS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DROSS/'tools'))
import pinned

RUNTIME_INPUT = 'crusoe-runtime'
MAX_UPLOAD = 24 * 1024 * 1024
DISK_FILE = 'dross/quadra-dross.hda'
MAX_WATCHDOG_SECONDS = 63 * 60
# Files the pinned runtime source must carry for the hardware q800 build.  In particular the audit/harness helpers
# are imported by the builder (for example vaio_warm_boot imports test_rv32_stage2_cms and _audit_stage2_blob
# imports test_vaio_real_silicon_audit, whose no-stage2 ensure_vaio_mbr_snapshot lives in test_m68k_stage2_cms);
# keeping them in the declared archive means no builder ever falls back to a home/other-checkout path.
REQUIRED_RUNTIME_FILES = (
    'tm5/vaio_quadra_boot.py', 'tm5/vaio_warm_loader.c', 'tm5/vaio_inflate.h', 'tm5/vaio_usb_hid.h',
    'tm5/vaio_m68k_boot.py', 'tm5/vaio_warm_boot.py', 'tm5/cms_mod_loader.py',
    'tm5/m68k_stage2_cms.py', 'tm5/test_vaio_real_silicon_audit.py', 'tm5/test_rv32_stage2_cms.py',
    'tm5/test_m68k_stage2_cms.py', 'tm5/quadra_stage2_platform.py', 'tm5/quadra_stage2_sys.py',
    'tm5/quadra_stage2_io.py', 'tm5/quadra_stage2_usb.py', 'tm5/quadra_stage2_hud.py',
)
WATCHDOG_GUARD = 'if (!RV32_NO_WATCHDOG) {\n                arm_ali_m7101_watchdog((uint8_t)RV32_WDT_REGCC);\n            }'


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def watchdog_regcc(seconds: int) -> int:
    """The ALi M7101 reg 0xCC low byte for SECONDS (same rules as the runtime's wdt_regcc_for_seconds)."""
    if not isinstance(seconds, int) or seconds <= 0:
        raise ValueError(f'watchdog seconds must be a positive integer, not {seconds!r}')
    if seconds <= 63:
        return 0x40 | seconds
    minutes = (seconds + 59)//60
    if minutes > 63:
        raise ValueError(f'watchdog {seconds} s exceeds the ALi M7101 63-minute maximum '
                         f'({MAX_WATCHDOG_SECONDS} s)')
    return 0x80 | minutes


def runtime_pin(root: Path = DROSS) -> dict:
    """The declared runtime source pin from platforms.toml: one pinned archive plus its source revision."""
    config = tomllib.loads((root/'platforms.toml').read_text())
    entry = config.get('inputs', {}).get(RUNTIME_INPUT)
    if not isinstance(entry, dict):
        raise ValueError(f'platforms.toml has no [inputs.{RUNTIME_INPUT}] source pin')
    files = entry.get('files')
    if not isinstance(files, dict) or len(files) != 1:
        raise ValueError(f'[inputs.{RUNTIME_INPUT}] must pin exactly one source archive')
    archive, sha256 = next(iter(files.items()))
    revision = str(entry.get('revision') or '')
    prefix = str(entry.get('prefix') or '')
    if len(revision) != 40 or any(c not in '0123456789abcdef' for c in revision):
        raise ValueError(f'[inputs.{RUNTIME_INPUT}] needs a full lowercase source revision')
    if not prefix or '/' in prefix or prefix in ('.', '..'):
        raise ValueError(f'[inputs.{RUNTIME_INPUT}] needs a simple archive top-directory prefix')
    if len(sha256) != 64 or any(c not in '0123456789abcdef' for c in sha256):
        raise ValueError(f'[inputs.{RUNTIME_INPUT}] needs a SHA-256 for {archive}')
    return {'archive': archive, 'sha256': sha256, 'revision': revision, 'prefix': prefix,
            'url': entry.get('url')}


def disk_file_relative(path: str) -> str:
    """The runtime accepts only the separate D:/dross/quadra-dross.hda fixture, never a Mac disk or a local path."""
    normalised = str(path).replace('\\', '/').strip('/')
    if normalised.lower() != DISK_FILE:
        raise ValueError(f'q800 disk file must be exactly {DISK_FILE!r}, not {path!r}')
    return DISK_FILE


def write_size_fixture(path: Path, size: int) -> Path:
    """A sparse file of exactly SIZE bytes: the runtime reads only its length, never its content."""
    if size <= 0 or size % 4096:
        raise ValueError(f'q800 disk size {size} must be a positive multiple of 4096')
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists() or path.is_symlink():
        raise ValueError(f'refusing to replace an existing file with a size fixture: {path}')
    with path.open('xb') as stream:
        stream.truncate(size)
    return path


def verify_runtime_elf(data: bytes) -> None:
    """The netboot agent accepts only a bounded Multiboot1 ELF32; reject anything else before staging."""
    if len(data) < 64:
        raise ValueError(f'runtime ELF is too small ({len(data)} bytes)')
    if len(data) > MAX_UPLOAD:
        raise ValueError(f'runtime ELF is {len(data)} bytes, over the {MAX_UPLOAD}-byte netboot agent limit')
    if data[:4] != b'\x7fELF' or data[4] != 1 or data[5] != 1:
        raise ValueError('runtime payload is not an ELF32 little-endian file')
    limit = min(len(data), 8192)
    for offset in range(0, limit - 11, 4):
        magic, flags, checksum = (int.from_bytes(data[offset+i:offset+i+4], 'little') for i in (0, 4, 8))
        if magic == 0x1BADB002 and (magic + flags + checksum) & 0xFFFFFFFF == 0:
            return
    raise ValueError('runtime payload has no Multiboot1 header in its first 8 KiB')


def audit_runtime_source(tree: Path) -> None:
    """Refuse a pinned tree that is missing builder inputs or whose --no-wdt would disturb an already-armed WDT."""
    tree = Path(tree)
    missing = [name for name in REQUIRED_RUNTIME_FILES if not (tree/name).is_file()]
    if missing:
        raise ValueError(f'pinned runtime source is missing required files: {", ".join(missing)}')
    loader = (tree/'tm5/vaio_warm_loader.c').read_text()
    # With RV32_NO_WATCHDOG=1 (GRUB/netboot agent armed the ALi M7101 from the bounded run lifetime), the loader
    # must skip both its initial arm and its pre-Stage-2 reload. Each uses the same guard.
    # The reload keeps slow framebuffer/NTFS setup out of the guest's shutdown budget.
    if loader.count('RV32_NO_WATCHDOG') != 2 or loader.count(WATCHDOG_GUARD) != 2:
        raise ValueError('pinned runtime watchdog guard changed: --no-wdt must leave an already-armed '
                         'ALi M7101 watchdog untouched')
    if 'regCC' in loader and ('disarm' in loader.lower() or 'wdt_disarm' in loader.lower()):
        raise ValueError('pinned runtime loader contains watchdog disarm code; refusing unattended probe build')


def _source_tree(pin: dict, archive: Path, cache: Path) -> Path:
    """Unpack the pinned runtime source through pinned.py into the builder tree's target cache."""
    archive = Path(archive)
    if not archive.is_file():
        raise ValueError(f'runtime source archive not found: {archive}')
    digest = pinned.file_sha256(archive)
    if digest != pin['sha256']:
        raise ValueError(f'runtime source archive SHA-256 {digest} does not match the pin {pin["sha256"]}')
    if not pinned.stored(pin['sha256']).exists():
        pinned.add(archive, pin['sha256'])
    tree = pinned.source_tree(pin.get('url'), pin['sha256'], cache, pin['prefix'],
                              version=pin['revision'][:12])
    if not tree.is_dir():
        raise ValueError(f'pinned runtime source tree missing after unpack: {tree}')
    return tree


def build_runtime_elf(
    *,
    out: Path,
    kernel: Path,
    bundle: Path,
    archive: Path,
    wdt_sec: int,
    disk_file: str | None = DISK_FILE,
    disk_bytes: int | None = None,
    dross_source: str = '',
    root: Path = DROSS,
    cache: Path | None = None,
    pin: dict | None = None,
    runner=subprocess.run,
    env: dict[str, str] | None = None,
) -> dict:
    """Build the runtime ELF into OUT and return its manifest (the caller writes it beside the artifact)."""
    out = Path(out)
    kernel = Path(kernel)
    bundle = Path(bundle)
    if not kernel.is_file() or not bundle.is_file():
        raise ValueError(f'q800 image inputs missing: {kernel} and/or {bundle}')
    if (disk_file is None) != (disk_bytes is None):
        raise ValueError('q800 disk needs both the D: file name and its byte size')
    canonical_disk = disk_file_relative(disk_file) if disk_file is not None else None
    regcc = watchdog_regcc(int(wdt_sec))
    pin = pin or runtime_pin(root)
    cache = Path(cache) if cache is not None else Path(root)/'target/crusoe-runtime'
    tree = _source_tree(pin, archive, cache)
    audit_runtime_source(tree)
    out.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix='.q800-runtime-', dir=out.parent) as temp:
        temp_path = Path(temp)
        command = [
            sys.executable, str(tree/'tm5/vaio_quadra_boot.py'),
            '--out', str(temp_path/'vaio-q800.elf'),
            '--q800-kernel', str(kernel.resolve()),
            '--q800-bundle', str(bundle.resolve()),
            '--wdt-sec', str(int(wdt_sec)),
            # This diagnostic target leaves the top 60-pixel border free for
            # the serial HUD. An 800x600 guest overwrites that evidence.
            '--screen', '640x480',
        ]
        if canonical_disk is not None:
            size_path = write_size_fixture(temp_path/'size-only.hda', int(disk_bytes))
            command += ['--q800-disk-file', canonical_disk, '--q800-disk-path', str(size_path)]
        # The hardware runtime must be the JIT build whatever the builder shell happened to export, and
        # the builder gets an empty private HOME so no default ROM/evidence/checkout path in a user home can leak in.
        child_home = temp_path/'home'
        child_home.mkdir()
        filtered = {k: v for k, v in (os.environ if env is None else env).items()
                    if k not in ('M68K040_JIT', 'M68K040_JIT_TIME', 'M68K040_JIT_STATS',
                                 'M68K040_JIT_PROF', 'M68K040_JIT_AB', 'QUADRA_STAGE2_NO_IO', 'HOME')}
        child_env = dict(child_home=str(child_home), M68K040_JIT='1', **filtered)
        if env is not None:
            child_env.update({k: v for k, v in env.items() if k not in ('M68K040_JIT', 'M68K040_JIT_TIME',
                                                                         'M68K040_JIT_STATS', 'M68K040_JIT_PROF',
                                                                         'M68K040_JIT_AB', 'QUADRA_STAGE2_NO_IO',
                                                                         'HOME')})
        child_env['HOME'] = str(child_home)
        child_env['M68K040_JIT'] = '1'
        result = runner(command, cwd=str(tree), env=child_env, capture_output=True, text=True, check=False)
        if result.returncode:
            raise RuntimeError(f'pinned runtime builder failed ({result.returncode}):\n'
                               f'{getattr(result, "stdout", "")}\n{getattr(result, "stderr", "")}')
        built = temp_path/'vaio-q800.elf'
        if not built.is_file():
            raise RuntimeError('pinned runtime builder succeeded but wrote no ELF')
        data = built.read_bytes()
        verify_runtime_elf(data)
        partial = out.with_name(out.name+'.partial')
        partial.write_bytes(data)
        partial.replace(out)

    manifest = {
        'artifact': out.name,
        'bytes': len(data),
        'sha256': _sha256(data),
        'dross_source': dross_source,
        'runtime_source': {'archive': pin['archive'], 'sha256': pin['sha256'],
                           'revision': pin['revision'], 'prefix': pin['prefix']},
        'kernel_sha256': _sha256(kernel.read_bytes()),
        'bundle_sha256': _sha256(bundle.read_bytes()),
        'q800_disk_file': canonical_disk,
        'q800_disk_bytes': int(disk_bytes) if canonical_disk is not None else None,
        'q800_disk_content_embedded': False,
        'watchdog': 'loader',
        'runtime_no_wdt': False,
        'wdt_sec': int(wdt_sec),
        'wdt_regcc': f'0x{regcc:02x}',
    }
    return manifest


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--kernel', type=Path, required=True)
    parser.add_argument('--bundle', type=Path, required=True)
    parser.add_argument('--runtime-archive', type=Path, required=True)
    parser.add_argument('--wdt-sec', type=int, required=True)
    parser.add_argument('--q800-disk-file', default=DISK_FILE)
    parser.add_argument('--q800-disk-bytes', type=int, default=None)
    parser.add_argument('--dross-source', default='')
    parser.add_argument('--manifest', type=Path, default=None)
    args = parser.parse_args(argv)
    disk_file = args.q800_disk_file or None
    if (disk_file is None) != (args.q800_disk_bytes is None):
        parser.error('--q800-disk-file and --q800-disk-bytes must be given together')
    manifest = build_runtime_elf(out=args.out, kernel=args.kernel, bundle=args.bundle,
                                 archive=args.runtime_archive, wdt_sec=args.wdt_sec,
                                 disk_file=disk_file, disk_bytes=args.q800_disk_bytes,
                                 dross_source=args.dross_source)
    manifest_path = args.manifest or args.out.with_suffix('.json')
    partial = manifest_path.with_name(manifest_path.name+'.partial')
    partial.write_text(json.dumps(manifest, indent=2)+'\n')
    partial.replace(manifest_path)
    print(json.dumps(manifest, sort_keys=True))
    return 0


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except (ValueError, RuntimeError) as error:
        print(f'q800_runtime: {error}', file=sys.stderr)
        raise SystemExit(1)
