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
    '@resource/hoki-usb-dma=resource/hoki-usb-dma %hoki-usb-dma-base=$hoki-usb-dma-base %hoki-usb-dma-size=$hoki-usb-dma-size '
    '@resource/hoki-ramoops=resource/hoki-ramoops %hoki-ramoops-size=$hoki-ramoops-size'
)

HOKI_WATCH_DSI_GRANTS = (
    '@resource/hoki-dsi0=resource/hoki-dsi0 %hoki-dsi0-base=$hoki-dsi0-base %hoki-dsi0-size=$hoki-dsi0-size '
    '@resource/hoki-dsi-dma=resource/hoki-dsi-dma %hoki-dsi-dma-base=$hoki-dsi-dma-base %hoki-dsi-dma-size=$hoki-dsi-dma-size'
)

HOKI_AUDIO_GRANTS = (
    '@resource/hoki-adsp-pas=resource/hoki-adsp-pas '
    '@resource/hoki-sdhc1=resource/hoki-sdhc1 %hoki-sdhc1-base=$hoki-sdhc1-base %hoki-sdhc1-size=$hoki-sdhc1-size '
    '@resource/hoki-sdcc1-clk=resource/hoki-sdcc1-clk %hoki-sdcc1-clk-base=$hoki-sdcc1-clk-base %hoki-sdcc1-clk-size=$hoki-sdcc1-clk-size '
    '@resource/hoki-apcs-ipc=resource/hoki-apcs-ipc %hoki-apcs-ipc-base=$hoki-apcs-ipc-base %hoki-apcs-ipc-size=$hoki-apcs-ipc-size '
    '@resource/hoki-rpm-msg=resource/hoki-rpm-msg %hoki-rpm-msg-base=$hoki-rpm-msg-base %hoki-rpm-msg-size=$hoki-rpm-msg-size '
    '@resource/hoki-lpass-mux=resource/hoki-lpass-mux %hoki-lpass-mux-base=$hoki-lpass-mux-base %hoki-lpass-mux-size=$hoki-lpass-mux-size '
    '@resource/hoki-dig-codec=resource/hoki-dig-codec %hoki-dig-codec-base=$hoki-dig-codec-base %hoki-dig-codec-size=$hoki-dig-codec-size '
    '@resource/hoki-slimbus=resource/hoki-slimbus %hoki-slimbus-base=$hoki-slimbus-base %hoki-slimbus-size=$hoki-slimbus-size '
    '@resource/hoki-pronto-pmu=resource/hoki-pronto-pmu %hoki-pronto-pmu-base=$hoki-pronto-pmu-base %hoki-pronto-pmu-size=$hoki-pronto-pmu-size '
    '@resource/hoki-i2c2=resource/hoki-i2c2 %hoki-i2c2-base=$hoki-i2c2-base %hoki-i2c2-size=$hoki-i2c2-size '
    '@resource/hoki-gpio6=resource/hoki-gpio6 %hoki-gpio6-base=$hoki-gpio6-base %hoki-gpio6-size=$hoki-gpio6-size '
    '@resource/hoki-gpio7=resource/hoki-gpio7 %hoki-gpio7-base=$hoki-gpio7-base %hoki-gpio7-size=$hoki-gpio7-size '
    '@resource/hoki-gpio12=resource/hoki-gpio12 %hoki-gpio12-base=$hoki-gpio12-base %hoki-gpio12-size=$hoki-gpio12-size '
    '@resource/hoki-gpio13=resource/hoki-gpio13 %hoki-gpio13-base=$hoki-gpio13-base %hoki-gpio13-size=$hoki-gpio13-size '
    '@resource/hoki-gpio68=resource/hoki-gpio68 %hoki-gpio68-base=$hoki-gpio68-base %hoki-gpio68-size=$hoki-gpio68-size '
    '@resource/hoki-gpio76=resource/hoki-gpio76 %hoki-gpio76-base=$hoki-gpio76-base %hoki-gpio76-size=$hoki-gpio76-size '
    '@resource/hoki-gpio77=resource/hoki-gpio77 %hoki-gpio77-base=$hoki-gpio77-base %hoki-gpio77-size=$hoki-gpio77-size '
    '@resource/hoki-gpio78=resource/hoki-gpio78 %hoki-gpio78-base=$hoki-gpio78-base %hoki-gpio78-size=$hoki-gpio78-size '
    '@resource/hoki-gpio79=resource/hoki-gpio79 %hoki-gpio79-base=$hoki-gpio79-base %hoki-gpio79-size=$hoki-gpio79-size '
    '@resource/hoki-gpio80=resource/hoki-gpio80 %hoki-gpio80-base=$hoki-gpio80-base %hoki-gpio80-size=$hoki-gpio80-size '
    '@resource/hoki-gpio89=resource/hoki-gpio89 %hoki-gpio89-base=$hoki-gpio89-base %hoki-gpio89-size=$hoki-gpio89-size '
    '@resource/hoki-gpio90=resource/hoki-gpio90 %hoki-gpio90-base=$hoki-gpio90-base %hoki-gpio90-size=$hoki-gpio90-size '
    '@resource/hoki-gpio94=resource/hoki-gpio94 %hoki-gpio94-base=$hoki-gpio94-base %hoki-gpio94-size=$hoki-gpio94-size '
    '@resource/hoki-gpio95=resource/hoki-gpio95 %hoki-gpio95-base=$hoki-gpio95-base %hoki-gpio95-size=$hoki-gpio95-size '
    '@resource/hoki-gpio125=resource/hoki-gpio125 %hoki-gpio125-base=$hoki-gpio125-base %hoki-gpio125-size=$hoki-gpio125-size '
    '@resource/hoki-gpio126=resource/hoki-gpio126 %hoki-gpio126-base=$hoki-gpio126-base %hoki-gpio126-size=$hoki-gpio126-size '
    '@resource/hoki-gpio130=resource/hoki-gpio130 %hoki-gpio130-base=$hoki-gpio130-base %hoki-gpio130-size=$hoki-gpio130-size '
    '@resource/hoki-smem=resource/hoki-smem %hoki-smem-base=$hoki-smem-base %hoki-smem-size=$hoki-smem-size '
    '@resource/hoki-adsp-fw=resource/hoki-adsp-fw %hoki-adsp-fw-base=$hoki-adsp-fw-base %hoki-adsp-fw-size=$hoki-adsp-fw-size '
    '@resource/hoki-wcnss-fw=resource/hoki-wcnss-fw %hoki-wcnss-fw-base=$hoki-wcnss-fw-base %hoki-wcnss-fw-size=$hoki-wcnss-fw-size '
    '@resource/hoki-wcnss-mmio=resource/hoki-wcnss-mmio %hoki-wcnss-mmio-base=$hoki-wcnss-mmio-base %hoki-wcnss-mmio-size=$hoki-wcnss-mmio-size '
    '@resource/hoki-wlan-dma=resource/hoki-wlan-dma %hoki-wlan-dma-base=$hoki-wlan-dma-base %hoki-wlan-dma-size=$hoki-wlan-dma-size '
    '@resource/hoki-uart6=resource/hoki-uart6 %hoki-uart6-base=$hoki-uart6-base %hoki-uart6-size=$hoki-uart6-size '
    '@resource/hoki-uart6-clk=resource/hoki-uart6-clk %hoki-uart6-clk-base=$hoki-uart6-clk-base %hoki-uart6-clk-size=$hoki-uart6-clk-size '
    '@resource/hoki-gpio20=resource/hoki-gpio20 %hoki-gpio20-base=$hoki-gpio20-base %hoki-gpio20-size=$hoki-gpio20-size '
    '@resource/hoki-gpio21=resource/hoki-gpio21 %hoki-gpio21-base=$hoki-gpio21-base %hoki-gpio21-size=$hoki-gpio21-size '
    '@resource/hoki-gpio22=resource/hoki-gpio22 %hoki-gpio22-base=$hoki-gpio22-base %hoki-gpio22-size=$hoki-gpio22-size '
    '@resource/hoki-gpio23=resource/hoki-gpio23 %hoki-gpio23-base=$hoki-gpio23-base %hoki-gpio23-size=$hoki-gpio23-size '
    '@resource/hoki-gpio47=resource/hoki-gpio47 %hoki-gpio47-base=$hoki-gpio47-base %hoki-gpio47-size=$hoki-gpio47-size '
    '@resource/hoki-gpio57=resource/hoki-gpio57 %hoki-gpio57-base=$hoki-gpio57-base %hoki-gpio57-size=$hoki-gpio57-size '
    '@resource/hoki-mss-q6=resource/hoki-mss-q6 %hoki-mss-q6-base=$hoki-mss-q6-base %hoki-mss-q6-size=$hoki-mss-q6-size '
    '@resource/hoki-mss-rmb=resource/hoki-mss-rmb %hoki-mss-rmb-base=$hoki-mss-rmb-base %hoki-mss-rmb-size=$hoki-mss-rmb-size '
    '@resource/hoki-mss-halt=resource/hoki-mss-halt %hoki-mss-halt-base=$hoki-mss-halt-base %hoki-mss-halt-size=$hoki-mss-halt-size '
    '@resource/hoki-mss-rst=resource/hoki-mss-rst %hoki-mss-rst-base=$hoki-mss-rst-base %hoki-mss-rst-size=$hoki-mss-rst-size '
    '@resource/hoki-mba-fw=resource/hoki-mba-fw %hoki-mba-fw-base=$hoki-mba-fw-base %hoki-mba-fw-size=$hoki-mba-fw-size '
    '@resource/hoki-rmtfs-buf=resource/hoki-rmtfs-buf %hoki-rmtfs-buf-base=$hoki-rmtfs-buf-base %hoki-rmtfs-buf-size=$hoki-rmtfs-buf-size '
    '@resource/hoki-modem-fw=resource/hoki-modem-fw %hoki-modem-fw-base=$hoki-modem-fw-base %hoki-modem-fw-size=$hoki-modem-fw-size '
    '@resource/hoki-dsi-dma=resource/hoki-dsi-dma %hoki-dsi-dma-base=$hoki-dsi-dma-base %hoki-dsi-dma-size=$hoki-dsi-dma-size '
    '@resource/hoki-audio-dma=resource/hoki-audio-dma %hoki-audio-dma-base=$hoki-audio-dma-base %hoki-audio-dma-size=$hoki-audio-dma-size'
)


def _read_dev_env() -> dict[str, str]:
    """Optional local-only dev credentials from `~/.config/dross/hoki-dev.env` (never committed)."""
    out: dict[str, str] = {}
    cfg_dir = Path.home() / '.config' / 'dross'
    env_file = cfg_dir / 'hoki-dev.env'
    if env_file.is_file():
        for raw in env_file.read_text(errors='ignore').splitlines():
            line = raw.strip()
            if not line or line.startswith('#') or '=' not in line:
                continue
            k, v = line.split('=', 1)
            out[k.strip()] = v.strip().strip('"').strip("'")
    key_file = cfg_dir / 'hoki-openai.key'
    if key_file.is_file() and 'HOKI_OPENAI_API_KEY' not in out:
        val = key_file.read_text(errors='ignore').strip()
        if val:
            out['HOKI_OPENAI_API_KEY'] = val
    return out


def init_conf(qemu: bool, wifi_ssid: str = '', wifi_pass: str = '', openai_key: str = '') -> str:
    if qemu:
        return (
            'channel pmic\n'
            'channel pmic_input\n'
            'channel input\n'
            'channel audio\n'
            'channel disp_ready\n'
            'native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq '
            '@resource/dma-physical=resource/dma @disp_ready=display '
            '%base=$virtio-base %count=$virtio-count %irq=$virtio-irq '
            '%display-phys=$display-phys %width=$display-width %height=$display-height %stride=$display-stride\n'
            'service hoki-pmicd @pmic=pmic @pmic_input=pmic-input @resource/system=resource/system\n'
            'service hoki-inputd @input=input @pmic_input=pmic-input\n'
            'service hoki-usbd @resource/system=resource/system\n'
            'service hoki-audiod @audio=audio\n'
            'service oscar-watch @display=display @pmic=pmic @input=input @audio=audio '
            '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format\n'
            'sleep 315360000000\n'
        )
    dev_env = _read_dev_env()
    wifi_ssid = wifi_ssid or dev_env.get('HOKI_WIFI_SSID', '')
    wifi_pass = wifi_pass or dev_env.get('HOKI_WIFI_PASS', '')
    openai_key = openai_key or os.environ.get('HOKI_OPENAI_API_KEY', '') or dev_env.get('HOKI_OPENAI_API_KEY', '')
    wifi_args = ''
    if wifi_ssid:
        wifi_args += f' %wifi-ssid={wifi_ssid}'
    if wifi_pass:
        wifi_args += f' %wifi-pass={wifi_pass}'
    bt_peer = os.environ.get('HOKI_BT_PEER', '') or dev_env.get('HOKI_BT_PEER', '')
    if bt_peer:
        wifi_args += f' %bt-peer={bt_peer}'
    bt_key = os.environ.get('HOKI_BT_KEY', '') or dev_env.get('HOKI_BT_KEY', '')
    if bt_key:
        wifi_args += f' %bt-key={bt_key}'
    bt_mac = os.environ.get('HOKI_BT_MAC', '') or dev_env.get('HOKI_BT_MAC', '')
    if bt_mac:
        wifi_args += f' %bt-mac-override={bt_mac}'
    chat_args = ''
    if openai_key:
        chat_args += f' %openai-api-key={openai_key}'
    return (
        'channel pmic\n'
        'channel pmic_input\n'
        'channel input\n'
        'channel audio\n'
        'channel audio_pcm\n'
        'channel eth\n'
        'channel wifi\n'
        'channel wifi_probe\n'
        'channel bt\n'
        'channel gps\n'
        'channel net_ready\n'
        'channel net_connect\n'
        'channel net_dns\n'
        'channel chat\n'
        f'service hoki-pmicd @pmic=pmic @pmic_input=pmic-input @resource/system=resource/system %boot-epoch=$boot-epoch {HOKI_PMIC_GRANTS}\n'
        f'service hoki-inputd @input=input @pmic_input=pmic-input {HOKI_INPUT_GRANTS}\n'
        f'service hoki-usbd {HOKI_USB_GRANTS}\n'
        f'service hoki-audiod @audio=audio @audio_pcm=audio-pcm @eth=ethernet @wifi=wifi @wifi_probe=wifi-probe @bt=bt @gps=gps %boot-epoch=$boot-epoch %bt-mac=$hoki-bt-mac{wifi_args} {HOKI_AUDIO_GRANTS}\n'
        'native unix-netd @eth=ethernet @net_ready=ready @net_connect=native/connect @net_dns=native/resolver %dhcp=1\n'
        f'service hoki-chatd @net_ready=ready @net_connect=native/connect @net_dns=native/resolver @chat=chat @audio_pcm=audio-pcm @wifi_probe=wifi-probe %boot-epoch=$boot-epoch{chat_args}\n'
        f'service oscar-watch @display=display @pmic=pmic @input=input @audio=audio @wifi=wifi @bt=bt @gps=gps @chat=chat {HOKI_WATCH_DSI_GRANTS} '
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
    parser.add_argument('--wifi-ssid', default=os.environ.get('HOKI_WIFI_SSID', ''), help='optional auto-connect Wi-Fi SSID')
    parser.add_argument('--wifi-pass', default=os.environ.get('HOKI_WIFI_PASS', ''), help='optional auto-connect Wi-Fi passphrase')
    parser.add_argument('--openai-key', default=os.environ.get('HOKI_OPENAI_API_KEY', ''), help='optional OpenAI API key (or ~/.config/dross/hoki-openai.key)')
    parser.add_argument('--source-sha', default='0' * 40)
    args = parser.parse_args()

    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    stage = ROOT / 'target/hoki-stage'
    stage.mkdir(parents=True, exist_ok=True)

    # 1. Build userspace binaries (init, hoki-pmicd, hoki-inputd, hoki-usbd, hoki-audiod, oscar-watch, hoki-chatd, unix-netd)
    user_bins = ['-p', 'init', '-p', 'hoki-hw', '--features', 'hoki-hw/native',
                 '--bin', 'init', '--bin', 'hoki-pmicd', '--bin', 'hoki-inputd', '--bin', 'hoki-usbd', '--bin', 'hoki-audiod']
    if args.qemu:
        user_bins += ['-p', 'virtiod', '--features', 'virtiod/native', '--bin', 'virtiod']
    run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none',
         '--config', 'profile.release.debug=0', *user_bins])
    desktop_tools = ROOT / 'desktop/tools'
    desktop_env = dict(
        os.environ,
        CC_aarch64_unknown_none=str(desktop_tools / 'cc-native-aarch64'),
        AR_aarch64_unknown_none=str(desktop_tools / 'ar-native'),
    )
    watch_bins = ['--bin', 'oscar-watch'] if args.qemu else ['--bin', 'oscar-watch', '--bin', 'hoki-chatd']
    run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '--config', 'profile.release.debug=0',
         '-p', 'oscar-watch', '--features', 'native', *watch_bins], env=desktop_env)

    netd_src = ROOT / 'unix/target/aarch64/native/aarch64-unknown-none/release/unix-netd'
    if not args.qemu and not netd_src.exists():
        run([sys.executable, 'netstack3/build-netd.py', '--arch', 'aarch64'])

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
    audiod_elf = module(user_rel / 'hoki-audiod', 'hoki-audiod')
    watch_elf = module(desktop_rel / 'oscar-watch', 'oscar-watch')

    modules = [
        f'init={init_elf}',
        f'init.conf={out / "init.conf"}',
        f'hoki-pmicd={pmicd_elf}',
        f'hoki-inputd={inputd_elf}',
        f'hoki-usbd={usbd_elf}',
        f'hoki-audiod={audiod_elf}',
        f'oscar-watch={watch_elf}',
    ]
    if args.qemu:
        virtiod_elf = module(user_rel / 'virtiod', 'virtiod')
        modules.append(f'virtiod={virtiod_elf}')
    else:
        netd_elf = module(netd_src, 'unix-netd')
        chatd_elf = module(desktop_rel / 'hoki-chatd', 'hoki-chatd')
        modules.append(f'unix-netd={netd_elf}')
        modules.append(f'hoki-chatd={chatd_elf}')

    conf = init_conf(args.qemu, wifi_ssid=args.wifi_ssid, wifi_pass=args.wifi_pass, openai_key=args.openai_key)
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
