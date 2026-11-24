#!/usr/bin/env python3
"""Build a muted SDM845 RAM-boot qualification image. Sends nothing to a device."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'phone'))
import enchilada_dtb
import fdt

# OEM manifests, also checked when the bundle and kernel LOAD are parsed.
MDT_SHA = {
    'enchilada': 'cbb454a45ba52683b6b6e6d05276a244e561069c9d6044ea4ccc8c8c1106db0b',
    'fajita': '8073da8bd40e1031fef87bcd0adfb18f26c62472174d2086a516a2dccdffada2',
}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--firmware', type=Path, required=True)
    parser.add_argument('--stock-dtb', type=Path, required=True)
    parser.add_argument('--mainline-dtb', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--owner-loss', action='store_true')
    args = parser.parse_args()
    board = enchilada_dtb.board(fdt.parse(args.mainline_dtb.read_bytes()))
    metadata = args.firmware.resolve() / 'adsp.mdt'
    q_fajita = board == 'fajita' and sha(metadata) == '74d4c4bca4c16edeafbe3b5d26214a4458aac4c4f11282088165ec2dea4b5704'
    if q_fajita and sha(args.stock_dtb) != '52d7ff0ac89faad5af73924fe97e09fea609914cbb161ebfbdb7d0bbc2a4f5a2':
        parser.error('Fajita 10.3.12 requires its stock v2.1 DTB')
    if not q_fajita and sha(metadata) != MDT_SHA[board]:
        parser.error('ADSP metadata does not match the selected model')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    read_start = '@resource/qcom-adsp-start=resource/qcom-adsp-start'
    owner = ' '.join([
        read_start, '@audioadmin=audio-admin', '@resource/qcom-adsp-power=resource/qcom-adsp-power',
        '@resource/qcom-adsp-prepare=resource/qcom-adsp-prepare',
        '@module/adsp-mdt=mdt', '@module/adsp-loads=loads',
    ])
    checks = (f'native-check qcom-audiod 23 {owner} %owner-loss=1\n'
              f'native-check qcom-audiod 2 {read_start}\n' if args.owner_loss else
              f'native-check qcom-audiod 0 {owner}\n')
    config = out / 'input.conf'
    console = ' '.join([
        'native dwc3d', '%ufs-domain=phone-console-domain', '@console-ready=console-ready', '@console-done=done', '@resource/system=resource/system',
        '@resource/qcom-usb-power=resource/qcom-usb-power', '@resource/qcom-usb-dma=resource/qcom-usb-dma',
        '%qcom-usb-dma-group=$qcom-usb-dma-group', '@resource/qcom-usb-core=resource/qcom-usb-core',
        '@resource/qcom-usb-qscratch=resource/qcom-usb-qscratch', '@resource/qcom-usb-phy=resource/qcom-usb-phy',
        '%qcom-usb-phy-seq=$qcom-usb-phy-seq', '%usb-serial=$qcom-serial', '%usb-until-ms=12500',
    ])
    config.write_text('check-timeout 14000\nchannel audioadmin\nchannel audioview\nchannel console-done\nchannel console-ready\nchannel episode1\n'
                      'broker @audioadmin=admin/audio @audioview=view/check %rules/check=audio:audio\n'
                      'native phone-console-domain @resource/qcom-ufs-power=resource/qcom-ufs-power '
                      '@resource/qcom-ufs-dma=resource/qcom-ufs-dma %qcom-ufs-dma-group=$qcom-ufs-dma-group\n'
                      + console + '\nrequire console-ready 7500 7265616479\nnative qcom-audio-check @audioview=audio-view @episode1=episode1\nsleep 400\n'
                      + checks + 'send episode1 complete\nwait console-done 13500\nreboot\n')

    with (out / 'build.log').open('wb') as log:
        def run(command, cwd=ROOT, **env):
            subprocess.run(command, cwd=cwd, env=dict(os.environ, **env),
                           stdout=log, stderr=subprocess.STDOUT, check=True)

        run(['cargo', 'run', '--offline', '--locked', '--release', '-p', 'qcom-audio', '--example', 'adsp_load',
             '--target-dir', str(out / 'cargo-driver'), '--', str(args.firmware.resolve()), str(out)], ROOT.parent / 'driver')
        (out / 'rust-staged.bin').unlink()
        target = out / 'cargo'
        run(['cargo', 'build', '--offline', '--locked', '--release', '--target', 'aarch64-unknown-none',
             '-p', 'qcom-audiod', '-p', 'dross-serviced', '--bins'], CARGO_TARGET_DIR=str(target))
        run(['cargo', 'build', '--offline', '--locked', '--release', '--target', 'aarch64-unknown-none',
             '-p', 'dwc3d', '--features', 'native', '--bin', 'dwc3d'], CARGO_TARGET_DIR=str(target))
        run(['cargo', 'build', '--offline', '--locked', '--release', '--target', 'aarch64-unknown-none',
             '--manifest-path', 'phone/console-domain/Cargo.toml'], CARGO_TARGET_DIR=str(target))
        native = target / 'aarch64-unknown-none/release'
        modules = []
        for program in ('qcom-audiod', 'qcom-audio-check', 'serviced', 'dwc3d', 'phone-console-domain'):
            converted = out / f'{program}.elf'
            run([sys.executable, 'rv64/module.py', str(native / program), str(converted)])
            modules.extend(('--module', f'{program}={converted}'))
        run([sys.executable, 'phone/build_enchilada.py', '--stock-dtb', str(args.stock_dtb.resolve()),
             '--mainline-dtb', str(args.mainline_dtb.resolve()), '--out', str(out), '--config', str(config),
             '--probe-watchdog', *modules, '--module', f'adsp-mdt={metadata}',
             '--module', f'adsp-loads={out / "adsp-loads.bin"}'])

    image = out / f'dross-{board}.img'
    receipt = {
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT)),
        'board': board,
        'owner_loss': args.owner_loss,
        'inputs': {str(path): sha(path) for path in (metadata, args.stock_dtb, args.mainline_dtb)},
        'outputs': {name: sha(out / name) for name in (image.name, 'qcom-audiod.elf', 'qcom-audio-check.elf',
                                                     'dwc3d.elf', 'serviced.elf', 'phone-console-domain.elf', 'adsp-loads.bin', config.name)},
    }
    (out / 'build.json').write_text(json.dumps(receipt, indent=2) + '\n')
    print(f'{image} {receipt["outputs"][image.name]}')


if __name__ == '__main__':
    main()
