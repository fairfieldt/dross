#!/usr/bin/env python3
"""Build the finite native kernel/init boot for the OnePlus 6 A6003 or 6T A6013, as the mainline tree names."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys

import abl_sim
import enchilada_dtb
import fdt
import mkboot
import spmi

ROOT = Path(__file__).resolve().parents[1]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--stock-dtb', type=Path, required=True)
    p.add_argument('--mainline-dtb', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--config', type=Path, help='Finite native init configuration')
    p.add_argument('--boot-display', type=Path, help='Versioned boot display property from the desktop profile')
    p.add_argument('--module', action='append', default=[], metavar='NAME=PATH',
                   help='Add an already prepared boot module; repeat for multiple modules')
    p.add_argument('--probe-watchdog', action='store_true',
                   help='Arm the qualified fixed watchdog for this finite probe boot')
    p.add_argument('--normal-use', action='store_true',
                   help='an interactive image, not a probe (instead of --probe-watchdog; /chosen dross,deadline-guard). '
                        'No guard: the hardware watchdog stays off, each operation has only its own deadline, and '
                        'there are no once-per-boot rules or session caps, so the boot needs no cable or session and '
                        'has no end. Hold power about 12 s to reset the phone')
    p.add_argument('--usb-session-ms', type=int,
                   help='with --probe-watchdog: allow a USB session this long (/chosen dross,usb-session-ms); '
                        'the kernel refuses more than 600000')
    p.add_argument('--enchilada-reset-snapshot', action='store_true', help='build only: bounded read-only GPIO64 diagnostic, requires the OnePlus 6 microphone plan permission before boot')
    p.add_argument('--enchilada-slim-census', type=Path, metavar='A6003_ADSP_INPUTS', help='fixed A6003 nameservice census only; pinned OEM ADSP files')
    p.add_argument('--enchilada-slim-power', action='store_true', help='with the fixed SLIM census: select NGD1 and vote active, read version/config/status, vote inactive; no codec access')
    p.add_argument('--enchilada-ngd-enumerate', action='store_true', help='after NGD1 power: negotiate register mode and ask the manager for exactly the two board codec addresses; no codec transfers')
    p.add_argument('--enchilada-hold-reset', action='store_true', help='fixed A6003 diagnostic: actively hold GPIO64 in reset; no high level or codec access')
    p.add_argument('--enchilada-codec-census', action='store_true', help='fixed S4A supply vote and bounded reset release for the two codec address queries; no microphone or codec register access')
    p.add_argument('--enchilada-codec-offcheck', action='store_true', help='under codec census only: read unbanked selector and chip identity, then page-select/read only the twenty fixed off-check fields; no audio data')
    p.add_argument('--enchilada-codec-clockcheck', action='store_true', help='finite silent codec MFD/master clock qualification with off reads before and after; no input path')
    p.add_argument('--enchilada-codec-cutoffcheck', action='store_true', help='silent GIC deadline test with the WCD inputs verified off')
    p.add_argument('--enchilada-indicator-check', action='store_true', help='kernel-owned framebuffer banner readback/retention across a silent cutoff, not a live mic')
    p.add_argument('--enchilada-afe-configcheck', action='store_true', help='send only fixed AFE bottom-TX config to real LPASS, no port start or capture')
    p.add_argument('--enchilada-silent-channel', action='store_true', help='qualify a silent 48k channel schedule and full removal; no ADC or capture port start')
    p.add_argument('--enchilada-page-check',action='store_true',help='same held USB/ADSP owner: fixed zero NC page, DSP MAP/UNMAP only; no input stream')
    p.add_argument('--enchilada-graph-check',action='store_true',help='silent ASM/ADM graph start/close while GPIO64 is clamped and no AFE is started; no READ operation')
    p.add_argument('--enchilada-bottom-meter',action='store_true', help='real A6003 bottom mic only, 12 x 20ms PCM reduced and erased, exclusive capture indicator and independent hardware reset, no recording or input endpoint')
    p.add_argument('--enchilada-wake-peer', action='store_true', help='finite private 48 kHz decoder handoff with no public PCM endpoint')
    p.add_argument('--wake-browser',type=Path,help='physical A6003 wake desktop: pinned ARM64 Servo input, RAM only')
    p.add_argument('--wcn-census',type=Path,metavar='PINNED_BT_FILES',help='no audio or discovery: HCI ready, then private SLIMbus instance 1 power census')
    a = p.parse_args()
    wcn=a.wcn_census.resolve() if a.wcn_census else None
    if wcn and (not a.enchilada_slim_census or any(value for name,value in vars(a).items() if name.startswith('enchilada_') and name!='enchilada_slim_census')):
        p.error('--wcn-census requires the pinned ADSP census alone, never a WCD or capture feature')
    if a.wake_browser and not a.enchilada_wake_peer:p.error('--wake-browser needs the fixed wake peer profile')
    if a.enchilada_wake_peer and not a.enchilada_bottom_meter:p.error('wake peer requires the guarded meter path')
    if a.enchilada_bottom_meter and not a.enchilada_graph_check:p.error('bottom-meter requires all qualified capture prerequisites')
    if a.enchilada_graph_check and not a.enchilada_page_check:p.error('graph check requires the validated private page and shared domain process')
    if a.enchilada_page_check and not a.enchilada_silent_channel:
        p.error('page qualification requires fixed silent profile')
    if a.enchilada_silent_channel and not a.enchilada_afe_configcheck:
        p.error('channel qualification requires silent bottom config profile')
    if a.enchilada_afe_configcheck and not a.enchilada_indicator_check:
        p.error('AFE qualification requires guarded silent image')
    if a.enchilada_indicator_check and not a.enchilada_codec_cutoffcheck:
        p.error('indicator qualification requires timed cutoff')
    if a.enchilada_codec_cutoffcheck and not a.enchilada_codec_clockcheck:
        p.error('timer qualification requires the silent clock path')
    if a.enchilada_codec_clockcheck and not a.enchilada_codec_offcheck:
        p.error('clock check requires both off checks')
    if a.enchilada_codec_offcheck and not a.enchilada_codec_census:
        p.error('off-check requires the fixed codec census')
    if a.enchilada_codec_census and not a.enchilada_ngd_enumerate:
        p.error('codec census requires the NGD1 census')
    if a.enchilada_ngd_enumerate and not a.enchilada_slim_power:
        p.error('enumeration requires the fixed NGD1 power path')
    features = []
    census = a.enchilada_slim_census.resolve() if a.enchilada_slim_census else None
    if a.enchilada_slim_power and not census:
        p.error('SLIM power requires the fixed A6003 census')
    if sum(map(bool,(census,a.enchilada_reset_snapshot,a.enchilada_hold_reset)))>1:
        p.error('select exactly one diagnostic')
    if a.enchilada_reset_snapshot or a.enchilada_hold_reset or census:
        if not a.probe_watchdog or a.normal_use or a.usb_session_ms is not None or a.module or a.config:
            p.error('reset snapshot requires only --probe-watchdog and the fixed minimal init')
        pins = ('2c01abd059d0a53d87f2438345a554c6b3cb7daf1a4d471a92274f5bea48805b',
                '4cc75600cdf8c543c8d1eae0ced02f8a262164dba72834650cdd31ca9b941109')
        if tuple(hashlib.sha256(path.read_bytes()).hexdigest() for path in (a.stock_dtb, a.mainline_dtb)) != pins:
            p.error('reset snapshot requires the pinned A6003 stock and mainline board descriptors')
        stages = ('wake_peer','bottom_meter','graph_check','page_check','silent_channel','afe_configcheck','indicator_check','codec_cutoffcheck',
                  'codec_clockcheck','codec_offcheck','codec_census','ngd_enumerate','slim_power',
                  'slim_census','hold_reset','reset_snapshot')
        stage = next(name for name in stages if getattr(a, 'enchilada_' + name))
        features = ['--features', 'enchilada-wcn-census' if wcn else 'enchilada-wake-browser' if a.wake_browser else 'enchilada-' + stage.replace('_', '-')]
    if a.usb_session_ms is not None and (not a.probe_watchdog or not 0 < a.usb_session_ms <= 600_000):
        p.error('--usb-session-ms needs --probe-watchdog and 1..600000 ms')
    if a.normal_use and (a.probe_watchdog or a.usb_session_ms is not None):
        p.error('--normal-use is not a probe: it takes no --probe-watchdog and no session, since nothing has to keep '
                'it alive')
    # Resolve/read caller inputs before changing cwd or replacing output files.
    config = a.config.read_bytes() if a.config else b'sleep 15000\nreboot\n'
    if a.enchilada_reset_snapshot or a.enchilada_hold_reset or census:
        # No general module/config input in snapshot mode. The USB UART sends
        # only boot logs; no disk device, radio, shell, network or camera.
        config = (b'native phone-console-domain @resource/qcom-ufs-power=resource/qcom-ufs-power '
                  b'@resource/qcom-ufs-dma=resource/qcom-ufs-dma %qcom-ufs-dma-group=$qcom-ufs-dma-group\n'
                  b'check-timeout 13500\nnative-check dwc3d 0 %ufs-domain=phone-console-domain '
                  b'@resource/qcom-usb-power=resource/qcom-usb-power @resource/qcom-usb-dma=resource/qcom-usb-dma '
                  b'%qcom-usb-dma-group=$qcom-usb-dma-group @resource/qcom-usb-core=resource/qcom-usb-core '
                  b'@resource/qcom-usb-qscratch=resource/qcom-usb-qscratch @resource/qcom-usb-phy=resource/qcom-usb-phy '
                  b'%qcom-usb-phy-seq=$qcom-usb-phy-seq @resource/system=resource/system '
                  b'%usb-serial=$qcom-serial %usb-until-ms=12000\nsleep 500\nreboot\n')
    if census:
        start = (b'native phone-adsp-startcheck @resource/qcom-adsp-power=resource/qcom-adsp-power '
                  b'@resource/qcom-adsp-prepare=resource/qcom-adsp-prepare @resource/qcom-adsp-start=resource/qcom-adsp-start '
                  b'@module/adsp-mdt=mdt @module/adsp-loads=loads\n')
        # ADSP preparation retains its watchdog ticket. Finish USB power/SMMU
        # startup first, without weakening exclusivity or petting the watchdog.
        config = (b'channel censusopen\nchannel censusdone\n' + config
                  .replace(b'check-timeout 13500\nnative-check dwc3d 0 ', b'native dwc3d @censusopen=console-ready @censusdone=done ')
                  .replace(b'sleep 500\n', b'require censusopen 5000 7265616479\n' + start + b'wait censusdone 13000\nsleep 500\n'))
    if a.enchilada_page_check:
        # Same process as the UFS lease: do not relax SMMU namespace custody.
        # Hold the domain for dwc3d; wait for its host-DTR receipt before PAS.
        lines=config.splitlines(keepends=True)
        ufs=next(x for x in lines if x.startswith(b'native phone-console-domain '))
        combined=start.rstrip()+b' @censusopen=console-open '+ufs.split(b' ',2)[2]
        config=b''.join(combined if x==ufs else x for x in lines if not x.startswith(b'require censusopen ') and x!=start)
    if a.enchilada_wake_peer:
        config = b'channel canvasready\nnative phone-console-domain @display=canvas @canvasready=canvas-ready\nrequire canvasready 2000 7265616479\nchannel wakepeer\nstart oscar-wake-peer @wakepeer=bottom-source\n' + config.replace(b'native phone-adsp-startcheck ',b'native phone-adsp-startcheck @wakepeer=wake-decoder ')
    if wcn:
        # Start only after the existing DTR handshake. Stage 6 is receive-only HCI startup, fixed NGD census, then controller off; no inquiry or audio.
        config=config.replace(start,b'native phone-btcheck @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %bt-patch-bytes=217676 %bt-nvm-bytes=4619 %btcheck-stage=6 @resource/qcom-adsp-power=adsp-power @resource/qcom-adsp-prepare=prepare @resource/qcom-adsp-start=start @module/adsp-mdt=mdt @module/adsp-loads=loads\n')
    modules = []
    wake_browser=a.wake_browser.resolve() if a.wake_browser else None
    names = {'init', 'init.conf', 'entropy.seed', 'boot-epoch'}
    for value in a.module:
        name, separator, filename = value.partition('=')
        if not separator or not 0 < len(name) < 64 or not name.isascii() or any(
                not (c.isalnum() or c in '.-_') for c in name) or name in names:
            p.error(f'invalid or duplicate module name: {name!r}')
        path = Path(filename).resolve()
        if not path.is_file() or path.stat().st_size == 0:
            p.error(f'module must be a nonempty file: {path}')
        names.add(name)
        modules.append(f'{name}={path}')
    if not config or len(modules) > 44:
        p.error('configuration must be nonempty; at most 44 additional modules are supported')
    try:
        request = spmi.boot_request(config.decode(), names)
    except ValueError as error:
        p.error(str(error))
    if request is not None and not (a.probe_watchdog or a.normal_use):
        p.error('spmid requires --probe-watchdog or --normal-use')
    out = a.out.resolve()
    mainline = fdt.parse(a.mainline_dtb.read_bytes())
    board = enchilada_dtb.board(mainline)
    tree = enchilada_dtb.adapt(fdt.parse(a.stock_dtb.read_bytes()), mainline)
    chosen = tree.find('/chosen')
    if chosen is None:
        p.error('adapted board tree has no /chosen node')
    try:
        enchilada_dtb.set_boot_display(chosen, a.boot_display.read_bytes() if a.boot_display else None)
    except (OSError, ValueError) as error:
        p.error(str(error))
    # Only the complete resolved driver route can introduce this handoff.
    chosen.props.pop(spmi.PROPERTY, None)
    if request is not None:
        chosen.set(spmi.PROPERTY, request)
    if wcn:
        chosen.set('dross,enchilada-wcn-census',b'WCN-HCI-NGD3-1\0')
    if a.enchilada_slim_power:
        chosen.set('dross,enchilada-slim-power', b'NGD1-QMI-v1\0')
    if census:
        chosen.set('dross,enchilada-slim-census', b'A6003-LPASS-NS1\0')
    if a.enchilada_codec_census:
        chosen.set('dross,enchilada-codec-census', b'A6003-WCD-ENUM1\0')
    if a.enchilada_hold_reset or a.enchilada_codec_census:
        chosen.set('dross,enchilada-hold-reset', b'A6003-GPIO64-HOLD1\0')
    if a.enchilada_reset_snapshot:
        chosen.set('dross,enchilada-reset-snapshot', b'A6003-GPIO64-v1\0')
    if a.probe_watchdog:
        chosen.set('dross,native-probe-watchdog', b'')
    if a.usb_session_ms is not None:
        chosen.set('dross,usb-session-ms', a.usb_session_ms.to_bytes(4, 'big'))
    if a.normal_use:
        # The kernel refuses a tree that asks for both (qcom_watchdog_runtime::admit).
        chosen.set('dross,deadline-guard', b'')
    out.mkdir(parents=True, exist_ok=True)
    (out / f'dross-{board}.dtb').write_bytes(tree.pack())

    def run(*args, env=None):
        subprocess.run([str(v) for v in args], cwd=ROOT, env=env, check=True)

    # Keep artifacts in this task's output, including Cargo's intermediate files.
    env = dict(os.environ, CARGO_TARGET_DIR=str(out / 'cargo'))
    run('cargo', 'build', '--locked', '--release', '--target',
        'aarch64-unknown-none', '-p', 'init', env=env)
    run(sys.executable, 'rv64/module.py',
        out / 'cargo/aarch64-unknown-none/release/init', out / 'init.elf')
    if a.enchilada_reset_snapshot or a.enchilada_hold_reset or census:
        for name, args in [('dwc3d', ['-p', 'dwc3d', '--features', 'native']),
                           ('phone-console-domain', ['--manifest-path', 'phone/console-domain/Cargo.toml'])]:
            run('cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', *args, env=env)
            run(sys.executable, 'rv64/module.py', out / 'cargo/aarch64-unknown-none/release' / name, out / (name + '.elf'))
            modules.append(f'{name}={out / (name + ".elf")}')
    if census:
        mdt = census / 'adsp.mdt'
        if hashlib.sha256(mdt.read_bytes()).hexdigest() != 'cbb454a45ba52683b6b6e6d05276a244e561069c9d6044ea4ccc8c8c1106db0b':
            p.error('not the A6003 OEM metadata')
        run('cargo', 'run', '--manifest-path', '../driver/Cargo.toml', '--locked', '--release', '-p', 'qcom-audio', '--example', 'adsp_load', '--', census, out, env=env)
        (out / 'rust-staged.bin').unlink()
        loads = out / 'adsp-loads.bin'
        if hashlib.sha256(loads.read_bytes()).hexdigest() != '7bdac3117d3731425c817fe983371e06934218b16e6e73da475af196caf0cb1c':
            p.error('not the A6003 LOAD segments')
        program='phone-btcheck' if wcn else 'phone-adsp-startcheck'
        manifest='phone/btcheck/Cargo.toml' if wcn else 'phone/adspstartcheck/Cargo.toml'
        run('cargo','build','--locked','--release','--target','aarch64-unknown-none','--manifest-path',manifest,*(['--features','ensured-wcn-census'] if wcn else []),env=env)
        checker=out/(program+'.elf');run(sys.executable,'rv64/module.py',out/'cargo/aarch64-unknown-none/release'/program,checker)
        modules.extend([f'adsp-mdt={mdt}',f'adsp-loads={loads}',f'{program}={checker}'])
        if wcn:
            from shell_image import BT_FIRMWARE
            for name,(rel,size,digest) in BT_FIRMWARE.items():
                path=wcn/Path(rel).name
                if path.stat().st_size!=size or hashlib.sha256(path.read_bytes()).hexdigest()!=digest:p.error('incorrect BT firmware: '+name)
                modules.append(f'{name}={path}')
    if a.enchilada_wake_peer:
        # Rebuild the decoder from the current tree; never ship fixture utterances or a shell.
        import tarfile
        run(sys.executable,'phone/wake-replay/build.py','phone')
        model=ROOT.parent/'target/wake-replay/phone/bundle'
        run('cargo','build','--locked','--release','--target','aarch64-unknown-none','-p','dross-unixd',env=env)
        run(sys.executable,'rv64/module.py',out/'cargo/aarch64-unknown-none/release/unixd',out/'unixd.elf')
        with tarfile.open(out/'rootfs.tar','w',format=tarfile.USTAR_FORMAT) as tar:
            for path in ['voice-model','voice-model/en-us']:
                info=tarfile.TarInfo(path); info.type=tarfile.DIRTYPE; info.mode=0o555;tar.addfile(info)
            for name in ('LICENSE.pocketsphinx','oscar.dict','browser.kws',*('en-us/'+n for n in ('README','feat.params','mdef','means','noisedict','sendump','transition_matrices','variances'))):
                tar.add(model/name,arcname='voice-model/'+name,recursive=False)
        modules.extend([f'unixd={out/"unixd.elf"}',f'rootfs.tar={out/"rootfs.tar"}',f'oscar-wake-peer={model/"oscar-wake-peer"}'])
    if wake_browser:
        sys.path.insert(0,str(ROOT/'phone/wake-replay'))
        import desktop
        assets,ui=desktop.build(ROOT,out,wake_browser);modules.extend(assets)
        marker=b'channel wakepeer\n';where=config.index(marker)
        # The compositor (not the stress client) is now the sole holder of the cropped display.
        assert config[:where].startswith(b'channel canvasready\n')
        config=ui+config[where:].replace(b'@wakepeer=bottom-source',b'@wakepeer=bottom-source %profile=command').replace(b'%usb-until-ms=12000',b'%usb-until-ms=15500').replace(b'wait censusdone 13000',b'wait censusdone 16500')
    env['DROSS_A64_INIT'] = str(out / 'init.elf')
    run('cargo', 'build', '--locked', '--release', '--target',
        'aarch64-unknown-none-softfloat', '-p', 'dross', *features, env=env)
    run(sys.executable, 'aarch64/image.py',
        out / 'cargo/aarch64-unknown-none-softfloat/release/dross', out / 'dross.Image')
    (out / 'init.conf').write_bytes(config)
    # Generate new entropy on every invocation, including subsequent physical boots. Deflated: boot_a and boot_b are
    # 64 MiB on both phones, and the shell image's bundle is 81 MB as it is (results/oneplus-6t/install-20261113/).
    run(sys.executable, 'rv64/pack.py', '--deflate', out / 'native.bundle',
        f'init={out / "init.elf"}', f'init.conf={out / "init.conf"}', *modules)
    image = mkboot.build((out / 'dross.Image').read_bytes(), tree.pack(),
                         (out / 'native.bundle').read_bytes())
    abl_sim.load(image, 8)
    target = out / f'dross-{board}.img'
    target.write_bytes(image)
    print(f'{target}: {len(image)} bytes; no phone commands were run')


if __name__ == '__main__':
    main()
