#!/usr/bin/env python3
"""Build the Fossil Gen 6 (hoki) Dross kernel + Oscar watch boot image from this tree.

Produces in --out DIR:
  - kernel.Image      Raw AArch64 Linux-format Dross kernel with embedded init
  - hoki.dtb          Compiled Fossil Gen 6 device tree (from watch/hoki.dts)
  - watch.bundle      Compressed Dross module bundle (init, hoki-pmicd, hoki-inputd, oscar-watch, init.conf)
  - dross-hoki.img    Android v0 boot image (2 KiB pages, Image.gz-dtb + watch.bundle) for fastboot boot
  - init.conf         Resolved init configuration (checked by user/init/tools/init_conf_check.py)

With --qemu, also packs `virtiod` and generates a QEMU virt/virtio-gpu init.conf so the exact
same kernel + Oscar watch stack can be verified end-to-end under QEMU GICv2 Cortex-A53.
"""
import argparse
import gzip
import hashlib
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WATCH = Path(__file__).resolve().parent

HOKI_PAGE = 2048
HOKI_BASE = 0x8000_0000
HOKI_KERNEL_ADDR = HOKI_BASE + 0x0000_8000
HOKI_RAMDISK_ADDR = HOKI_BASE + 0x0100_0000
HOKI_TAGS_ADDR = HOKI_BASE + 0x0000_0100
ARM64_MAGIC = b'ARM\x64'

HOKI_PMIC_GRANTS = (
    '@resource/hoki-spmi-core=resource/hoki-spmi-core '
    '%hoki-spmi-core-base=$hoki-spmi-core-base %hoki-spmi-core-size=$hoki-spmi-core-size '
    '@resource/hoki-spmi-chnls=resource/hoki-spmi-chnls '
    '%hoki-spmi-chnls-base=$hoki-spmi-chnls-base %hoki-spmi-chnls-size=$hoki-spmi-chnls-size '
    '@resource/hoki-spmi-obsrvr=resource/hoki-spmi-obsrvr '
    '%hoki-spmi-obsrvr-base=$hoki-spmi-obsrvr-base %hoki-spmi-obsrvr-size=$hoki-spmi-obsrvr-size '
    '@resource/hoki-spmi-cnfg=resource/hoki-spmi-cnfg '
    '%hoki-spmi-cnfg-base=$hoki-spmi-cnfg-base %hoki-spmi-cnfg-size=$hoki-spmi-cnfg-size'
)

HOKI_INPUT_GRANTS = (
    '%probe-i2c=1 '
    '@resource/hoki-gpio14=resource/hoki-gpio14 %hoki-gpio14-base=$hoki-gpio14-base %hoki-gpio14-size=$hoki-gpio14-size '
    '@resource/hoki-gpio15=resource/hoki-gpio15 %hoki-gpio15-base=$hoki-gpio15-base %hoki-gpio15-size=$hoki-gpio15-size '
    '@resource/hoki-gpio35=resource/hoki-gpio35 %hoki-gpio35-base=$hoki-gpio35-base %hoki-gpio35-size=$hoki-gpio35-size '
    '@resource/hoki-gpio64=resource/hoki-gpio64 %hoki-gpio64-base=$hoki-gpio64-base %hoki-gpio64-size=$hoki-gpio64-size '
    '@resource/hoki-gpio65=resource/hoki-gpio65 %hoki-gpio65-base=$hoki-gpio65-base %hoki-gpio65-size=$hoki-gpio65-size '
    '@resource/hoki-gpio74=resource/hoki-gpio74 %hoki-gpio74-base=$hoki-gpio74-base %hoki-gpio74-size=$hoki-gpio74-size '
    '@resource/hoki-gpio126=resource/hoki-gpio126 %hoki-gpio126-base=$hoki-gpio126-base %hoki-gpio126-size=$hoki-gpio126-size '
    '@resource/hoki-i2c4=resource/hoki-i2c4 %hoki-i2c4-base=$hoki-i2c4-base %hoki-i2c4-size=$hoki-i2c4-size'
)

HOKI_USB_GRANTS = (
    '@resource/system=resource/system '
    '@resource/hoki-usb-core=resource/hoki-usb-core %hoki-usb-core-base=$hoki-usb-core-base %hoki-usb-core-size=$hoki-usb-core-size '
    '@resource/hoki-usb-dma=resource/hoki-usb-dma %hoki-usb-dma-base=$hoki-usb-dma-base %hoki-usb-dma-size=$hoki-usb-dma-size'
)


def init_conf(qemu: bool) -> str:
    if qemu:
        return (
            'channel pmic\n'
            'channel pmic_input\n'
            'channel input\n'
            'channel disp_ready\n'
            'native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq '
            '@resource/dma-physical=resource/dma @disp_ready=display '
            '%base=$virtio-base %count=$virtio-count %irq=$virtio-irq '
            '%display-phys=$display-phys %width=$display-width %height=$display-height %stride=$display-stride\n'
            'service hoki-pmicd @pmic=pmic @pmic_input=pmic-input @resource/system=resource/system\n'
            'service hoki-inputd @input=input @pmic_input=pmic-input\n'
            'service hoki-usbd @resource/system=resource/system\n'
            'service oscar-watch @display=display @pmic=pmic @input=input '
            '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format\n'
            'sleep 315360000000\n'
        )
    return (
        'channel pmic\n'
        'channel pmic_input\n'
        'channel input\n'
        f'service hoki-pmicd @pmic=pmic @pmic_input=pmic-input @resource/system=resource/system %boot-epoch=$boot-epoch {HOKI_PMIC_GRANTS}\n'
        f'service hoki-inputd @input=input @pmic_input=pmic-input {HOKI_INPUT_GRANTS}\n'
        f'service hoki-usbd {HOKI_USB_GRANTS}\n'
        'service oscar-watch @display=display @pmic=pmic @input=input '
        '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format\n'
        'sleep 315360000000\n'
    )


def pack_android_v0(image: bytes, dtb: bytes, ramdisk: bytes) -> bytes:
    """Pack a Fossil Gen 6 / lk2nd Android boot image v0 (2 KiB pages, Image.gz-dtb + ramdisk)."""
    if image[56:60] != ARM64_MAGIC:
        raise ValueError('kernel is not a raw arm64 Image')
    kernel = gzip.compress(image, compresslevel=9, mtime=0) + dtb
    header = bytearray(HOKI_PAGE)
    struct.pack_into(
        '<8s10I',
        header,
        0,
        b'ANDROID!',
        len(kernel),
        HOKI_KERNEL_ADDR,
        len(ramdisk),
        HOKI_RAMDISK_ADDR,
        0,
        0,
        HOKI_TAGS_ADDR,
        HOKI_PAGE,
        0,
        0,
    )
    digest = hashlib.sha1()
    for part in (kernel, ramdisk, b''):
        digest.update(part + struct.pack('<I', len(part)))
    header[576:576 + digest.digest_size] = digest.digest()

    def pad(blob: bytes) -> bytes:
        rem = len(blob) % HOKI_PAGE
        return blob if rem == 0 else blob + bytes(HOKI_PAGE - rem)

    return bytes(header) + pad(kernel) + pad(ramdisk)


def compile_dtb(dts: Path, dtb: Path) -> None:
    dtc = shutil.which('dtc') or '/opt/homebrew/bin/dtc'
    if not Path(dtc).exists():
        raise SystemExit('dtc not found on PATH (install dtc via Homebrew or apt)')
    subprocess.run([dtc, '-I', 'dts', '-O', 'dtb', '-o', str(dtb), str(dts)], check=True)


def run(cmd, cwd=ROOT, env=None):
    subprocess.run([str(c) for c in cmd], cwd=cwd, env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='output directory')
    parser.add_argument('--qemu', action='store_true', help='build QEMU virtio-gpu watch image instead of physical Hoki')
    parser.add_argument('--source-sha', default='0' * 40)
    args = parser.parse_args()

    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    stage = ROOT / 'target/hoki-stage'
    stage.mkdir(parents=True, exist_ok=True)

    # 1. Build userspace binaries (init, hoki-pmicd, hoki-inputd, hoki-usbd, oscar-watch, optional virtiod)
    user_bins = ['-p', 'init', '-p', 'hoki-hw', '--features', 'hoki-hw/native',
                 '--bin', 'init', '--bin', 'hoki-pmicd', '--bin', 'hoki-inputd', '--bin', 'hoki-usbd']
    if args.qemu:
        user_bins += ['-p', 'virtiod', '--features', 'virtiod/native', '--bin', 'virtiod']
    run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none',
         '--config', 'profile.release.debug=0', *user_bins])
    run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '--config', 'profile.release.debug=0',
         '-p', 'oscar-watch', '--features', 'native', '--bin', 'oscar-watch'])

    user_rel = ROOT / 'target/aarch64-unknown-none/release'
    desktop_rel = ROOT / 'desktop/target/aarch64-unknown-none/release'

    # 2. Strip/normalize ELFs via rv64/module.py
    def module(src: Path, name: str) -> Path:
        dst = stage / f'{name}.elf'
        run([sys.executable, 'rv64/module.py', src, dst])
        return dst

    init_elf = module(user_rel / 'init', 'init')
    pmicd_elf = module(user_rel / 'hoki-pmicd', 'hoki-pmicd')
    inputd_elf = module(user_rel / 'hoki-inputd', 'hoki-inputd')
    usbd_elf = module(user_rel / 'hoki-usbd', 'hoki-usbd')
    watch_elf = module(desktop_rel / 'oscar-watch', 'oscar-watch')

    modules = [
        f'init={init_elf}',
        f'init.conf={out / "init.conf"}',
        f'hoki-pmicd={pmicd_elf}',
        f'hoki-inputd={inputd_elf}',
        f'hoki-usbd={usbd_elf}',
        f'oscar-watch={watch_elf}',
    ]
    if args.qemu:
        virtiod_elf = module(user_rel / 'virtiod', 'virtiod')
        modules.append(f'virtiod={virtiod_elf}')

    conf = init_conf(args.qemu)
    (out / 'init.conf').write_text(conf)

    # 3. Pack compressed module bundle
    bundle = out / 'watch.bundle'
    run([sys.executable, 'rv64/pack.py', '--deflate', bundle, *modules])

    # 4. Build Dross AArch64 kernel with embedded init.elf
    env = dict(os.environ, DROSS_A64_INIT=str(init_elf))
    run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none-softfloat', '-p', 'dross'], env=env)
    kernel_image = out / 'kernel.Image'
    run([sys.executable, 'aarch64/image.py',
         ROOT / 'target/aarch64-unknown-none-softfloat/release/dross', kernel_image])

    # 5. Compile Fossil Gen 6 DTB and pack Android v0 boot image
    dtb = out / 'hoki.dtb'
    compile_dtb(WATCH / 'hoki.dts', dtb)
    boot_img = out / 'dross-hoki.img'
    boot_img.write_bytes(pack_android_v0(kernel_image.read_bytes(), dtb.read_bytes(), bundle.read_bytes()))
    print(f'hoki build complete: {boot_img} ({boot_img.stat().st_size} bytes)')


if __name__ == '__main__':
    main()
