#!/usr/bin/env python3
"""Compose the full AArch64 application build with J413 drivers and external USB app storage."""
import argparse
import hashlib
import ipaddress
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from module import compact
from pack import pack, unpack
from root_modules import PREFIX, relocate, manifest as root_manifest, APPLE_SERVICES, WIFI_SERVICES, AOP_SERVICES, CAMERA_SERVICES, BOOT_UPDATE_SERVICES
from firmware import FIRMWARE_SHA256
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog


def startup(value):
    """Apps to start with the desktop, by their catalog IDs (desktop/oscar/catalog.toml); `chat` is Oscar's."""
    shipped = app_catalog.platform('hallow', {'browser'})
    allowed = {entry.id for entry in shipped.entries if entry.listed} | {'chat'}
    entries = value.split(',')
    if not entries or len(entries) != len(set(entries)) or not set(entries) <= allowed:
        raise argparse.ArgumentTypeError('Use unique application names separated by commas: ' + ', '.join(sorted(allowed)))
    return ','.join('oscar-chat-gui' if entry == 'chat' else entry for entry in entries)


def dcp_service(settings):
    """The internal display service with its kernel resources; `settings` are extra %key=value options."""
    registers = ' '.join(f'%disp-{n}-{k}=$apple-dcp-disp-{n}-{k}' for n in range(5) for k in ('base', 'size', 'iova'))
    return ('service apple-dcpd @resource/apple-dcp-asc=asc %asc-base=$apple-dcp-asc-base %asc-size=$apple-dcp-asc-size '
            '@resource/apple-dcp-mailbox=mailbox %mailbox-base=$apple-dcp-mailbox-base %mailbox-size=$apple-dcp-mailbox-size '
            '@resource/apple-dcp-dma=dma %device=$apple-dcp-dma %iova=$apple-dcp-iova '
            '@resource/apple-dcp-display-dma=display-dma %display-device=$apple-dcp-display-dma '
            '@resource/apple-dcp-piodma-dma=piodma-dma %piodma-device=$apple-dcp-piodma-dma '
            '%boot-surface=$apple-dcp-boot-surface %display-width=$display-width %display-height=$display-height '
            f'%display-stride=$display-stride %display-format=$display-format {registers} {settings}').rstrip()


CAMERA_CALIBRATION = '/usr/lib/dross/firmware/isp-imx558.dat'


# The camera owner registers `camera` and `camera/status`; desktop programs reach them through the
# launcher's view, which hands `camera` only to programs listed with camera reach.
CAMERA_RULES = 'camera:camera,camera/status:camera'


def camera_service(settings):
    """The built-in camera's ISP driver with its kernel resources; `settings` are extra %key=value options.
    With `@camadmin=services` among them it serves the camera; without, it runs a capture test and exits."""
    registers = ' '.join(f'@resource/apple-isp-{n}={n} %{n}-base=$apple-isp-{n}-base %{n}-size=$apple-isp-{n}-size'
                         for n in ('coproc', 'words', 'power'))
    # Serving, it is an init `service` (DRIVER-RESTART.md): ship.py --restart apple-isp replaces it without a reboot.
    how = 'service apple-isp' if '@camadmin=services' in settings.split() else 'native apple-isp'
    return (f'{how} {registers} @resource/apple-isp-dma=dma %device=$apple-isp-dma '
            '%heap-top=$apple-isp-heap-top %platform=$apple-isp-platform %mbox=$apple-isp-mbox %gpio=$apple-isp-gpio '
            f'%mbox2=$apple-isp-mbox2 @{CAMERA_CALIBRATION}=calibration {settings}').rstrip()


# Wi-Fi: PMGR and pinctrl own power and reset for the PCIe Wi-Fi group, the SMC its radio rail; apple-pcie-link
# brings up the BCM4387 and joins a network saved in fsd's private `wifi` directory (never in the bundle).
WIFI_ROOT = '/dross-m2/wifi'
# The internal SSD's FAT boot partition (DROSSBOOT): apple-ans serves only it, by GUID, to boot-update, which installs
# an image ship.py --boot staged in .dross-boot/update, keeping the current one as previous.bin. Nothing staged: it
# only reads and reports, and apple-ans then stops the controller.
DROSSBOOT_GUID = '8BA673CE-7483-40A4-B417-94081283AA78'
BOOT_UPDATE_CHANNELS = ['channel bootslots', 'channel bootview']
BOOT_UPDATE_SERVICES_LINES = [
    'service apple-ans ' + ' '.join(f'@resource/apple-ans-{n}={n} %{n}-base=$apple-ans-{n}-base %{n}-size=$apple-ans-{n}-size'
                                    for n in ('coprocessor', 'nvme', 'sart'))
    + f' @resource/apple-ans-dma=dma %mailbox-offset=$apple-ans-mailbox-offset @bootslots=block %partition={DROSSBOOT_GUID} %writable=1',
    # After the desktop's lines: having run 30 s is its sign that a trial boot came up (dross-boot-slot, set by stage 1).
    'service boot-update @+bootslots=block @bootview=view %command=apply %slot=$dross-boot-slot']
BOOT_UPDATE_BROKER = ' @bootview=view/bootupdate %rules/bootupdate=files:files'
# The kernel log of this boot and the three before it, on the writable disk (unix/probe/logd.c).
LOG_ROOT = '/dross-m2/log'
# Programs shipped to a running session (desktop/tools/ship.py), on the writable disk: fsd serves this as `programs`,
# which the launcher prefers to its own modules, and the root's /oscar/bin/VERSION and /oscar/apps.conf point here.
PROGRAMS_ROOT = '/dross-m2/oscar'
# With --tailscale, Rag connects to its server by the server's MagicDNS name: tailscaled's SOCKS proxy resolves tailnet
# names but not rd.tdf.sh, which only the tailnet's split DNS knows. TLS still verifies rd.tdf.sh (Rag's `rag-at`).
RAG_TAILNET_ADDRESS = 'rd.camel-vibes.ts.net:443'
PROTOCOL_VERSION = re.search(r'pub const VERSION: u16 = (\d+);', (ROOT / 'desktop/core/src/protocol.rs').read_text())[1]
WIFI_CHANNELS = ['channel pmgrobserve', 'channel pmgrready', 'channel pinctrlreset', 'channel pinctrlready',
                 'channel pmgrwifi', 'channel smcradio', 'channel wifiethernet', 'channel wifistore',
                 'channel wifiadmin', 'channel wifiui', 'channel wifisuspend']
WIFI_OWNERS = ['service apple-pmgr @hardware/apple-pmgr=hardware @pmgrwifi=wifi @pmgrobserve=observe @pmgrready=ready',
               'require pmgrready 5000 7265616479',
               'service apple-pinctrl @hardware/apple-pinctrl=hardware @pmgrobserve=power @pinctrlreset=reset @pinctrlready=ready',
               'require pinctrlready 5000 7265616479',
               'native-check apple-audio-cutoff-low-check 0 @hardware/apple-audio-cutoff-low-check=descriptor %cpu=0']
# A `service`: init restarts it and a shipped build replaces it (DRIVER-RESTART.md); a stopping run hands its
# link and DMA domain to the next.
# Off CPU 0: its one-time DMA domain create and map spend ~64 ms in the kernel, and apple-audio is pinned
# to CPU 0 with a speaker-model deadline (results/apple-m2/session/ram-check-9530df3e).
WIFI_SERVICE = ('service apple-pcie-link %mode=wifi %cpu=7 @hardware/apple-pcie-link=hardware @hardware/apple-pcie-dma=dma '
                '@pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio @/usr/lib/dross/firmware/wifi-4387.bin=firmware '
                '@wifiethernet=ethernet @wifistore=store @wifiadmin=services @wifisuspend=power-participant')
# Speakers: apple-audio owns the amplifiers, MCA/ADMAC and the AP88 lease; the pinned Asahi thermal model runs as
# its own process. Applications get streams from the launcher's factory; the tray gets the volume control.
AUDIO_CHANNELS = ['channel pmgraudio', 'channel speakermodel', 'channel audiofactory', 'channel audiocontrol']
# apple-audio is a `service` (DRIVER-RESTART.md): init replays its capsules to each run and restarts it, and
# `ship.py --restart apple-audio` replaces it; the model outlives it and serves each run's epoch in turn. The model is
# a service too, so a new build ships the same way (the speakers cut until apple-audio's next run, which follows).
AUDIO_OWNERS = ['service dross-speaker-model @speakermodel=feedback',
                'service apple-audio @hardware/apple-audio=hardware @pmgraudio=power '
                '@hardware/apple-audio-muted-init=cutoff @hardware/apple-audio-playback=playback @hardware/apple-audio-jack=jack '
                '@speakermodel=model @audiofactory=factory @audiocontrol=control %cpu=0']
# unix-netd's second link: wired is preferred, Wi-Fi carries traffic while wired is down.
WIFI_NETD_LINK = ' @wifiethernet=ethernet2 %dhcp2=1'
# The private store, the Wi-Fi control service, and the launcher's own view of that service.
WIFI_BROKER = ' @wifistore=view/wifi %rules/wifi=wifi:files @wifiadmin=admin/wifi @wifiui=view/wifiui %rules/wifiui=wifi/control:wifi'


def configuration(base, address, gateway, dns, start, writable_root=None, filesystem_uuid=None, agx=False, browser_url=None,
                  wifi=False, wifi_check=False, dcp=None, windowd_gpu=False, screenshot_port=None, audio=False, vkcheck=False, observe=0,
                  mic=False, mic_check=None, mic_restart=False, quake=False, quake_demo=None, vulkan_driver=False, wifi_netd='shared', soak_minutes=30,
                  lid_suspend=True, tailscale=False,
                  camera=False, camera_test=None, camera_check=None, camera_settings='', boot_update=False):
    # GPU programs get the platform's Vulkan driver with their AGX connections (toolchain/driver-module).
    driver = ' @module/vulkan-honeykrisp=vulkan-driver' if vulkan_driver else ''
    # wifi_netd='separate' (soak A/B only): Wi-Fi gets its own netd, the 09f82ceb layout, and the soak uses it.
    separate = wifi and wifi_netd == 'separate'
    lines = base.replace('channel seat\n', 'channel seat 2\nchannel smc\nchannel smcready\n').splitlines()
    # powerd ends the session from the watchdog, the power button or the launcher's Restart and Shut Down,
    # then restarts or powers off through the SMC.
    result = ['channel sessiondone 2', 'channel smcpower', 'channel smcsystem', 'channel smcevents',
              'channel powersystem', 'channel powermenu', 'channel powerready', 'channel poweradmin'] \
        + (['channel agx'] if agx else []) \
        + (['channel scanout', 'channel dcpready'] if windowd_gpu and dcp is not None else []) \
        + (WIFI_CHANNELS if wifi else []) + (['channel wificheck'] if wifi_check else []) \
        + (['channel soaknet', 'channel soakresolver'] if wifi_check == 'soak' else []) \
        + (['channel wifinetservice', 'channel wifinetready'] if separate else []) \
        + (['channel shot', 'channel shotnet'] if screenshot_port else []) \
        + (AUDIO_CHANNELS if audio else []) + (['channel pmgrobserve', 'channel pmgrready'] if audio and not wifi else []) \
        + (['channel micadmin'] if mic else []) + (['channel miccheck', 'channel micdenied'] if mic_check is not None else []) \
        + (['channel dcpsuspend'] if dcp is not None else []) \
        + (['channel camadmin'] if camera else []) + (['channel camcheck', 'channel camdenied'] if camera_check is not None else []) \
        + (BOOT_UPDATE_CHANNELS if boot_update else []) \
        + (['channel miccheck2'] if mic_restart else [])
    power = ('service powerd @smcpower=smc @smcsystem=smc-system @powersystem=system @smcevents=events '
             '@sessiondone=session @powermenu=power-menu @powerready=ready @poweradmin=services/broker-admin '
             # `reboot` and `poweroff` from a shell (SSH included) end the session the same way (init's unix-power).
             '@unix-power=power-menu/unix')
    if wifi:
        # Wi-Fi is quiesced when the lid closes and resumed when it opens (powerd::suspend).
        power += ' @wifisuspend=participant/wifi'
    if dcp is not None:
        # The display goes black with its backlight off, after Wi-Fi; it comes back first.
        power += ' @dcpsuspend=participant/display'
    if not lid_suspend:
        power += ' %lid-suspend=0'
    usb = ('native apple-usbd @resource/apple-usb-1-mmio=resource/mmio @resource/apple-usb-1-irq=resource/irq '
           '@resource/apple-usb-1-dma=resource/dma @disk=block @ethernet=ethernet @seat=seat '
           '%base=$apple-usb-1-base %irq=$apple-usb-1-irq %device=$apple-usb-1-dma %granule=$apple-usb-1-granule '
           '%width=$display-width %height=$display-height')
    smc = ('service apple-smc @resource/apple-smc-mailbox=mailbox %mailbox-base=$apple-smc-mailbox-base '
           '%mailbox-size=$apple-smc-mailbox-size @resource/apple-smc-sram=sram %sram-base=$apple-smc-sram-base '
           '%sram-size=$apple-smc-sram-size @smc=gpio @smcready=ready @smcpower=power @smcsystem=restart '
           '@smcevents=events %chip=$apple-smc-chip %board=$apple-smc-board '
           '@resource/apple-smc-spmi=spmi %spmi-base=$apple-smc-spmi-base %spmi-size=$apple-smc-spmi-size')
    mtp = ['native apple-mtp']
    for name in ['asc', 'mailbox', 'dockirq', 'fifo']:
        mtp += [f'@resource/apple-mtp-{name}={name}', f'%{name}-base=$apple-mtp-{name}-base',
                f'%{name}-size=$apple-mtp-{name}-size']
    mtp += ['@resource/apple-mtp-dma=dma', '@resource/apple-mtp-irq=irq', '%device=$apple-mtp-dma',
            '%irq=$apple-mtp-irq', '%sram-base=$apple-mtp-sram-base', '%sram-size=$apple-mtp-sram-size',
            # RTKit management messages wake the owner instead of a 1 ms poll.
            '@resource/apple-mtp-mailbox-irq=mailbox-irq', '%mailbox-irq=$apple-mtp-mailbox-irq',
            '@smc=gpio', '@module/tpmtfw-j413.bin=firmware', '@seat=seat',
            '%width=$display-width', '%height=$display-height']
    after = []
    for line in lines:
        if ('tailscale' in line and not tailscale) or 'DROSS_SOURCE_SHA=' in line:
            continue
        if line.startswith('native virtiod '):
            result += ['service apple-watchdog @resource/apple-watchdog=resource/mmio @sessiondone=done '
                       '%base=$apple-watchdog-base %hz=$apple-watchdog-hz %seconds=$apple-watchdog-seconds',
                       usb, smc + (' @smcradio=radio %radio-profile=$apple-smc-radio-profile' if wifi else ''),
                       'require smcready 5000 7265616479', power, 'require powerready 5000 7265616479',
                       ' '.join(mtp)] + (WIFI_OWNERS if wifi else [])
            if audio:
                if not wifi:
                    result += ['service apple-pmgr @hardware/apple-pmgr=hardware @pmgrobserve=observe @pmgrready=ready',
                               'require pmgrready 5000 7265616479']
                result[-len(WIFI_OWNERS) if wifi else -2] += ' @pmgraudio=audio'
                result += AUDIO_OWNERS
            continue
        if line.startswith('require fsready ') and writable_root:
            # Where ship.py's programs land; created before the launcher first looks.
            result += [line, f'check /bin/busybox 0 mkdir -p /disk{PROGRAMS_ROOT}/bin/{PROTOCOL_VERSION}',
                       f'service /usr/bin/logd %unix=1 /disk{LOG_ROOT}']
            continue
        if line.startswith('sleep '):
            result.append('require sessiondone 90000000 646f6e65')
            continue
        if line == 'reboot':
            line = 'reboot powersystem'
            if observe:
                # init keeps the network and the log up through a final sleep, then restarts:
                # capture-network.py's capture at the runtime mark still finds the machine.
                result.append(line)
                line = f'sleep {observe * 1000}'
        if line.startswith('native fsd '):
            line = line.replace('%writable=1 ', '').replace('%files-root=/home %source-root=/home',
                                                          f'%partition=2 %files-root={writable_root or "/"} %source-root={writable_root or "/"}')
            if filesystem_uuid:
                line += f' %uuid={filesystem_uuid}'
            if writable_root:
                line += ' %writable=1'
            if wifi:
                line += f' %wifi-root={WIFI_ROOT}'
            if writable_root:
                line += f' %programs-root={PROGRAMS_ROOT}'
        if line.startswith('broker '):
            # powerd registers the read-only `power` service (OPWR status, never control); desktop programs
            # such as the tray's battery icon find it through their view.
            line = line.replace('%rules/desktop=', '%rules/desktop=power:power,') + ' @poweradmin=admin/power'
            # The tray's own view: the battery from powerd.
            line = line.replace('%rules/tray=', '%rules/tray=power:power,')
            if writable_root:
                line = line.replace('%rules/desktop=', '%rules/desktop=programs:files,')
        if mic and line.startswith('broker '):
            # apple-aop registers `microphone` (capture) and `microphone/state` (whether capture runs, never audio).
            # The launcher connects `microphone` only for a program whose apps.conf line has microphone reach.
            line = line.replace('%rules/desktop=', '%rules/desktop=microphone:microphone,microphone/state:microphone,')
            # The tray's in-use indicator: whether a capture runs, never audio.
            line = line.replace('%rules/tray=', '%rules/tray=microphone/state:microphone,')
            line += ' @micadmin=admin/microphone'
            if mic_check is not None:
                line += (' @miccheck=view/miccheck %rules/miccheck=microphone:microphone,microphone/state:microphone'
                         ' @micdenied=view/micdenied %rules/micdenied=files:files,net/connect:network')
            if mic_restart:
                line += ' @miccheck2=view/miccheck2 %rules/miccheck2=microphone:microphone,microphone/state:microphone'
        if camera and line.startswith('broker '):
            line = line.replace('%rules/desktop=', f'%rules/desktop={CAMERA_RULES},') + ' @camadmin=admin/camera'
            if camera_check is not None:
                # With writable storage the check can save a frame (%save=NAME) where programs keep their files.
                files = ',files:files' if writable_root else ''
                line += (f' @camcheck=view/camcheck %rules/camcheck={CAMERA_RULES}{files} '
                         '@camdenied=view/camdenied %rules/camdenied=camera/status:camera')
        if boot_update and line.startswith('broker '):
            line += BOOT_UPDATE_BROKER
        if wifi and line.startswith('broker '):
            line += WIFI_BROKER
            if wifi_check:
                line += ' @wificheck=view/wificheck %rules/wificheck=wifi/control:wifi'
        if line.startswith('native unix-netd '):
            # The VM's resolver address gives way to the wired network's.
            line = re.sub(r' %dns-server=\S+', '', line)
            # The soak's HTTPS leaves by Wi-Fi: wired keeps its subnet (SSH, logs) but no default route.
            via = '' if wifi_check == 'soak' else f' %gateway={gateway}'
            line += f' %ip={address.ip} %prefix={address.network.prefixlen}{via} %dns-server={dns}'
            if wifi_check == 'soak' and not separate:
                line += ' @soaknet=native/network @soakresolver=native/resolver'
            if screenshot_port:
                line += ' @shotnet=native/listen'
            if wifi and not separate:
                line += WIFI_NETD_LINK
            if separate:
                result.append(line)
                line = ('native unix-netd @wifiethernet=ethernet @wifinetservice=service @wifinetready=ready %dhcp=1'
                        + (' @soaknet=native/network @soakresolver=native/resolver' if wifi_check == 'soak' else ''))
        if line.startswith('native oscar-session '):
            if wifi:
                result.append(WIFI_SERVICE)
            if wifi_check:
                # Waits for the service, then reads it once: describe, scan, status, saved networks.
                result.append(f'native wifi-control-check @wificheck=view %mode={wifi_check}'
                              + (f' %minutes={soak_minutes}' if wifi_check == 'soak' else ''))
            if wifi_check == 'soak':
                # Back-to-back 100 MiB HTTPS downloads over Wi-Fi, one summary a minute. Not Cloudflare's
                # speed test: it answers 429 after ~300 MB (run 26).
                result.append('native tls-download-check @soaknet=network @soakresolver=resolver '
                              '@module/tls-roots.pem=ca %epoch=$boot-epoch %host=proof.ovh.net '
                              '%path=/files/100Mb.dat %bytes=104857600 %rounds=0 %start=60')
            if mic:
                # The sole AOP owner. The microphones are powered only while a capture session runs.
                # Moved (@!): the grant has one owner and cannot be duplicated.
                owner = 'service apple-aop @hardware/apple-aop=hardware @micadmin=services'
                if mic_check is not None:
                    # It first measures the microphones itself; then a client does the same through the service,
                    # with the indicator state checked around it. Both log levels and a spectrum and keep no audio.
                    owner += f' %mode=check %ms={mic_check} %verbose=1' + (' %restart-check=1' if mic_restart else '')
                result.append(owner)
                if mic_check is not None:
                    result.append(f'native mic-service-check @miccheck=view @micdenied=denied %ms={mic_check}')
                    if mic_restart:
                        # Then a restart as ship.py --restart does it: the same build shipped, init stops the
                        # running owner and starts the shipped one, and a second client measures again.
                        result += ['check /bin/busybox 0 sleep 16', 'check /bin/busybox 0 mkdir -p /tmp/services',
                                   f'check /bin/busybox 0 cp /{PREFIX}apple-aop /tmp/services/apple-aop',
                                   'check /bin/busybox 0 sleep 8',
                                   f'native mic-service-check @miccheck2=view %ms={mic_check}']
            result += ['require netready 30000 7265616479',
                       'check /usr/sbin/dropbearconvert 0 openssh dropbear /etc/test-hostkey /tmp/m2-hostkey',
                       # With Wi-Fi, also on its address: wired SSH is slow and lossy once Wi-Fi is up
                       # while Wi-Fi moved 3 MB in 0.3 s (results/net-two-links-2045).
                       f'start /usr/sbin/dropbear -F -s -p {"" if wifi else f"{address.ip}:"}22 -r /tmp/m2-hostkey',
                       'check /usr/bin/kmsg 0 /tmp/boot.log']
            if dcp is not None:
                if windowd_gpu:
                    # The GPU compositor draws into dcpd's surface; the session waits until dcpd serves it.
                    result += [dcp_service(dcp) + ' @scanout=scanout @dcpready=ready @dcpsuspend=power-participant', 'require dcpready 30000 7265616479']
                else:
                    result.append(dcp_service(dcp) + ' @dcpsuspend=power-participant')
            if camera:
                result.append(camera_service(f'@camadmin=services {camera_settings}'.rstrip()))
            elif camera_test is not None:
                result.append(camera_service(camera_test))
            if camera_check is not None:
                # One client with camera authority and one view without: streams, then checks the camera went off.
                # A service that checks only when shipped (camera-check %run-from-start): the image boots without
                # touching the camera, and `ship.py --restart camera-check` runs the check on the running machine.
                result.append(f'service camera-check @camcheck=view @camdenied=denied %run-from-start=2 {camera_check}'.rstrip())
            line += ' %offset=$display-offset %scale=2'
            if windowd_gpu:
                # oscar-windowd-gpu composes on the AGX through its own renderer connection.
                line += ' @module/oscar-windowd-gpu=module/oscar-windowd-gpu @+agx=gpu %windowd=native' + driver
                if dcp is not None:
                    line += ' @scanout=scanout'
            if screenshot_port:
                # A test's pictures of the screen, and its clicks: `nc ADDRESS PORT < /dev/null > screen.ppm` from the wired network.
                line += ' @shot=screenshot'
                after.append(f'native oscar-screenshot @shot=windowd @shotnet=network %port={screenshot_port}')
            if agx:
                # The sole AGX owner; native GPU programs get renderer connections through the launcher. A service,
                # so a new build replaces it on the running machine (user/apple-agxd/RESTART.md).
                result.append('service apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve')
                if vkcheck:
                    # The renderer's correctness checks on this GPU, before any compositor uses it.
                    result.append('native-check oscar-vkcheck 0 @+agx=gpu' + driver)
            if browser_url and 'browser' in start.split(','):
                # netd is ready before the USB Ethernet link comes up (about 4 s later on hallow); a page
                # the browser opens at boot would fail as unreachable (results/apple-m2/servo-network/hw-tls-lan-1).
                result.append('check /bin/busybox 0 sleep 10')
        if line.startswith('native oscar-launcher '):
            line = line.replace('%start=terminal', f'%start={start}').replace('%source-path=/disk/home', f'%source-path=/disk{writable_root or ""}')
            # With --tailscale, tailscaled's SOCKS proxy reaches tailnet-only servers (webb3, Rag's rd.tdf.sh).
            line = (line if tailscale else line.replace(' %proxy=127.0.0.1:1055', '')) + ' @powermenu=power-menu'
            # A shell's `open NAME`, and a program that opens /dev/microphone, ask the user's session here
            # (init's unix-grants).
            line += ' @unix-grants=shell-grants'
            if tailscale and '%rag=' in line:
                line += f' %rag-at={RAG_TAILNET_ADDRESS}'
            # The VM renders the browser on the CPU; here it needs the GPU grant the hardware desktop adds.
            line = line.replace(' %gpu-software=1', '')
            if agx:
                # A driver module shipped as bin/VERSION/vulkan-honeykrisp takes the place of this one.
                line += ' @+agx=gpu' + driver + (' %vulkan-driver=vulkan-honeykrisp' if driver else '')
            if browser_url:
                line += f' %browser-url={browser_url}'
            if audio:
                line += ' @audiofactory=audio'
            if quake:
                # The native vkQuake on the GPU instead of QuakeGL on softpipe. Its data is in the user's files
                # (folder Quake), which the launcher grants it.
                # The catalog's hallow base grants no Quake module (QuakeGL is no longer listed for it); an older base
                # grants QuakeGL's, which this replaces.
                if '@module/oscar-quakegl=module/oscar-quakegl' in line:
                    line = line.replace('@module/oscar-quakegl=module/oscar-quakegl', '@module/oscar-quake=module/oscar-quake')
                elif '@module/oscar-quake=module/oscar-quake' not in line:
                    line += ' @module/oscar-quake=module/oscar-quake'
                if quake_demo:
                    line += f' %demo={quake_demo}'
        if line.startswith('service oscar-tray ') and boot_update:
            after += BOOT_UPDATE_SERVICES_LINES
        if line.startswith('service oscar-tray '):
            # The tray, which init runs as a service: Wi-Fi control through its own view, the system volume.
            if wifi:
                line += ' @wifiui=wifi'
            if audio:
                line += ' @audiocontrol=volume'
        result.append(line)
        result += after
        after.clear()
    text = '\n'.join(result) + '\n'
    if (text.count('native apple-usbd ') != 1 or text.count('native apple-mtp ') != 1
            or text.count('service powerd ') != 1 or text.count('\nreboot powersystem\n') != 1
            or text.count('@powermenu=power-menu') != 2
            or ((windowd_gpu or vkcheck or quake) and not agx)
            or (quake and text.count('@module/oscar-quake=module/oscar-quake') != 1)
            or sum('%writable=1' in l.split() for l in text.splitlines() if l.startswith('native fsd ')) != int(bool(writable_root))):
        raise ValueError('Unexpected base desktop service graph')
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inputs', type=Path, required=True, help='this checkout\'s completed aarch64/build-desktop.py output')
    parser.add_argument('--firmware', type=Path, required=True, help='J413 13.5 tpmtfw from apple/firmware.py')
    parser.add_argument('--address', type=ipaddress.IPv4Interface, required=True, help='wired development address and prefix')
    parser.add_argument('--gateway', type=ipaddress.IPv4Address, required=True)
    parser.add_argument('--dns', type=ipaddress.IPv4Address)
    parser.add_argument('--start', type=startup, default='terminal', help='application names, separated by commas')
    parser.add_argument('--filesystem-uuid', type=uuid.UUID, help='required ext4 identity on USB partition 2')
    parser.add_argument('--writable-files-root', help='existing app directory within the external filesystem; requires --filesystem-uuid')
    parser.add_argument('--browser-url', help='page Browser opens instead of a blank one, e.g. when started with --start')
    parser.add_argument('--agx', action='store_true', help='start the AGX owner; the launcher gets its GPU factory (Browser needs it)')
    parser.add_argument('--dcp', nargs='?', const='', metavar='SETTINGS',
                        help='start the internal display service (apple-dcpd); SETTINGS are its %%key=value options, '
                             'e.g. "%%scanout-ms=5000 %%brightness=300"')
    parser.add_argument('--windowd-gpu', type=Path, metavar='FILE',
                        help='compose on the GPU with this oscar-windowd-gpu (desktop/gpu/build-m2.py); needs --agx, '
                             'and with --dcp it draws into the DCP scanout surface')
    parser.add_argument('--observe', type=int, default=0, metavar='SECONDS',
                        help='keep the network and log up this long after the session ends, before the restart')
    parser.add_argument('--vulkan-driver', type=Path, metavar='FILE',
                        help='the Vulkan driver module (toolchain/vulkan-module/build.py --family honeykrisp), given to '
                             'GPU programs with their AGX connections; needs --agx')
    parser.add_argument('--vkcheck', type=Path, metavar='FILE',
                        help='run this oscar-vkcheck (desktop/gpu/build-m2.py) once the AGX owner starts; needs --agx')
    parser.add_argument('--quake', type=Path, metavar='FILE',
                        help='the launcher\'s Quake is this native oscar-quake (desktop/gpu/build-m2.py --quake) on the GPU, '
                             'with its data in the folder Quake of the user\'s files; needs --agx')
    parser.add_argument('--quake-demo', metavar='NAME', help='with --quake: Quake runs timedemo NAME when it starts')
    parser.add_argument('--camera', action='store_true', help='serve the built-in camera to programs with camera reach')
    parser.add_argument('--camera-settings', default='', metavar='SETTINGS',
                        help='with --camera: %%key=value options for the driver, e.g. "%%delay-ms=12000"')
    parser.add_argument('--camera-check', nargs='?', const='', metavar='SETTINGS',
                        help='with --camera: run camera-check against the service; SETTINGS are its %%key=value options, '
                             'e.g. "%%frames=60 %%mode=0"')
    parser.add_argument('--camera-test', metavar='SETTINGS',
                        help='instead of --camera: the driver captures by itself, logs frame statistics and exits; '
                             'SETTINGS are its %%key=value options, e.g. "%%frames=8 %%sessions=2 %%firmware-log=1"')
    parser.add_argument('--camera-daemon', type=Path, default=Path('/usr/sbin/appleh13camerad'),
                        help='macOS camera daemon holding the IMX558 calibration file (macOS keeps it here)')
    parser.add_argument('--wifi', action='store_true', help='bring up Wi-Fi and join a network saved on the device')
    parser.add_argument('--wifi-netd', choices=['shared', 'separate'], default='shared',
                        help='soak A/B: Wi-Fi as netd link 2 (standard) or in its own netd')
    parser.add_argument('--soak-minutes', type=int, default=30)
    parser.add_argument('--wifi-check', choices=['read', 'cycle', 'power', 'soak'],
                        help='with --wifi: log one read of the Wi-Fi control service, or cycle the radio and time the reconnect')
    parser.add_argument('--wifi-firmware', type=Path, default=Path('/usr/share/firmware/wifi/C-4387__s-C2'),
                        help='directory with the BCM4387 hokkaido firmware files (macOS keeps them here)')
    parser.add_argument('--audio', type=Path, metavar='SPEAKER_MODEL',
                        help='speaker audio: the dross-speaker-model ELF built per toolchain/speaker-safety')
    parser.add_argument('--mic', action='store_true',
                        help='start the internal microphones\' owner (apple-aop) and its capture service, for programs '
                             'whose apps.conf line has microphone reach')
    parser.add_argument('--mic-restart-check', action='store_true',
                        help='with --mic-check: also stop the always-on processor cleanly, start it again and measure once more')
    parser.add_argument('--mic-check', nargs='?', const=2000, type=int, metavar='MS',
                        help='with the microphone service: measure the internal microphones for MS ms (default 2000, at most '
                             '5000), directly and through the service; logs levels and a spectrum, keeps no audio')
    parser.add_argument('--tailscale', action='store_true',
                        help='run tailscaled (state in the writable files root\'s .tailscale; enroll once with tailscale up) '
                             'and give apps its SOCKS proxy, for tailnet-only servers; requires --writable-files-root')
    parser.add_argument('--boot-update', action='store_true',
                        help='serve the internal SSD\'s DROSSBOOT partition (only it) to boot-update, which installs a staged '
                             'boot image with the previous one kept as the rollback slot; nothing staged, it only reads')
    parser.add_argument('--no-lid-suspend', action='store_true',
                        help='closing the lid does nothing (for an image whose suspend is not yet qualified on hardware)')
    parser.add_argument('--screenshot-port', type=int, help='for tests: serve a PPM of the screen to each TCP connection on this port, after an optional "click X Y" '
                             'line; "open COMMAND" starts a program instead (desktop/native/src/bin/oscar-screenshot.rs)')
    parser.add_argument('--out', type=Path, default=ROOT / 'target/apple-m2-desktop')
    args = parser.parse_args()
    inputs, out = args.inputs.resolve(), args.out.resolve()
    if not inputs.is_relative_to(ROOT / 'target') or not out.is_relative_to(ROOT / 'target'):
        parser.error('Inputs and output must be under this checkout\'s target/.')
    if args.browser_url and not re.fullmatch(r'https?://\S{1,2000}', args.browser_url):
        parser.error('--browser-url takes an absolute http(s) URL without spaces')
    if args.quake_demo and (not args.quake or not re.fullmatch(r'[A-Za-z0-9_]{1,32}', args.quake_demo)):
        parser.error('--quake-demo takes a demo name and needs --quake')
    if (args.windowd_gpu or args.vkcheck or args.quake or args.vulkan_driver) and not args.agx:
        parser.error('--windowd-gpu, --vkcheck, --quake and --vulkan-driver need --agx: they render through the AGX owner.')
    if (args.windowd_gpu or args.vkcheck or args.quake) and not args.vulkan_driver:
        parser.error('--windowd-gpu, --vkcheck and --quake need --vulkan-driver: they load the driver the platform grants.')
    if args.mic_restart_check and args.mic_check is None:
        parser.error('--mic-restart-check needs --mic-check')
    if args.mic_check is not None and not 100 <= args.mic_check <= 5000:
        parser.error('--mic-check takes 100 to 5000 ms')
    if args.camera and args.camera_test is not None or args.camera_check is not None and not args.camera:
        parser.error('--camera-test replaces --camera; --camera-check needs --camera.')
    if args.gateway not in args.address.network:
        parser.error('Gateway must be on the selected wired subnet.')
    if args.tailscale and args.writable_files_root is None:
        parser.error('--tailscale keeps the node\'s identity on the writable files root: add --writable-files-root.')
    if args.writable_files_root is not None:
        parts = args.writable_files_root.split('/')[1:]
        if (not args.filesystem_uuid or not args.writable_files_root.startswith('/') or not parts
                or any(not re.fullmatch(r'[A-Za-z0-9._-]+', part) or part in {'.', '..'} for part in parts)):
            parser.error('Writable storage needs --filesystem-uuid and an absolute directory below the filesystem root.')
    if hashlib.sha256(args.firmware.read_bytes()).hexdigest() != FIRMWARE_SHA256:
        parser.error('Firmware differs from the validated J413 13.5 cohort.')
    manifest = json.loads((inputs / 'manifest.json').read_text())
    source = inputs / 'desktop.bundle'
    if manifest.get('platform', 'hallow') != 'hallow':
        parser.error('Base desktop was built for another platform\'s apps: build it with aarch64/build-desktop.py --platform hallow.')
    if manifest['architecture'] != 'aarch64' or hashlib.sha256(source.read_bytes()).hexdigest() != manifest['files']['desktop.bundle']['sha256']:
        parser.error('Base desktop bundle does not match its AArch64 manifest.')
    data = source.read_bytes()
    if data[:8] != b'DROSSRV1':
        parser.error('Invalid base module bundle.')
    entries = unpack(data)
    modules = {}
    out.mkdir(parents=True, exist_ok=True)
    directory = out / 'modules'
    directory.mkdir(exist_ok=True)
    for name, payload in entries.items():
        if name in ['init.conf', 'entropy.seed', 'boot-epoch', 'virtiod']:
            continue
        if payload[:4] == b'\x7fELF':
            if payload[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<H', payload, 18)[0] != 183:
                parser.error(f'{name}: expected AArch64 ELF')
            # QuakeGL uses the Unix dynamic interpreter and is already stripped; preserve it unchanged.
            if struct.unpack_from('<H', payload, 16)[0] == 2:
                payload = compact(payload)
        target = directory / name
        target.write_bytes(payload)
        modules[name] = target
    native = ROOT / 'target/aarch64-unknown-none/release'
    services = (['init', 'apple-usbd', 'apple-smc', 'apple-mtp', 'apple-watchdog', 'powerd'] + (['apple-agxd'] if args.agx else [])
                + (['apple-pmgr'] if args.wifi or args.audio else []) + (['apple-dcpd'] if args.dcp is not None else [])
                + (['apple-isp'] if args.camera or args.camera_test is not None else [])
                + (['apple-ans'] if args.boot_update else []))
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                    '--config', 'profile.release.debug=0', *[a for name in services for a in ('-p', name)]],
                   cwd=ROOT, check=True)
    if args.wifi:
        build = ['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config', 'profile.release.debug=0']
        subprocess.run(build + ['-p', 'pcid', '--bin', 'apple-pcie-link'], cwd=ROOT, check=True)
        # Separate workspaces: build into this checkout's target/ like the rest.
        separate = build + ['--target-dir', str(ROOT / 'target')]
        subprocess.run(separate + ['--manifest-path', 'user/apple-pinctrl/Cargo.toml', '--bin', 'apple-pinctrl', '--features', 'native'],
                       cwd=ROOT, check=True)
        subprocess.run(separate + ['--manifest-path', 'user/apple-audio/tools/cutoff-low-check/native/Cargo.toml',
                                   '--bin', 'apple-audio-cutoff-low-check'], cwd=ROOT, check=True)
        services += ['apple-pcie-link', 'apple-pinctrl', 'apple-audio-cutoff-low-check']
        if args.wifi_check:
            subprocess.run(build + ['-p', 'oscar-wifi-control', '--features', 'native', '--bin', 'wifi-control-check'],
                           cwd=ROOT, check=True)
            services.append('wifi-control-check')
        if args.wifi_check == 'soak':
            tools = ROOT / 'desktop/tools'
            subprocess.run(build + ['--manifest-path', 'desktop/Cargo.toml', '--target-dir', str(ROOT / 'desktop/target'),
                                    '-p', 'oscar-tls', '--features', 'check', '--bin', 'tls-download-check'], cwd=ROOT, check=True,
                           env=dict(os.environ, CC_aarch64_unknown_none=str(tools / 'cc-native-aarch64'),
                                    AR_aarch64_unknown_none=str(tools / 'ar-native')))
            target = directory / 'tls-download-check'
            target.write_bytes(compact((ROOT / 'desktop/target/aarch64-unknown-none/release/tls-download-check').read_bytes()))
            modules['tls-download-check'] = target
            # proof.ovh.net's roots (ISRG Root X1/X2).
            target = directory / 'tls-roots.pem'
            target.write_bytes((ROOT / 'desktop/webb3/ca/roots.pem').read_bytes())
            modules['tls-roots.pem'] = target
    if args.audio:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                        '--config', 'profile.release.debug=0', '-p', 'apple-audio', '--features', 'native,feedback-native',
                        '--bin', 'apple-audio'], cwd=ROOT, check=True)
        services.append('apple-audio')
    if args.boot_update:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config',
                        'profile.release.debug=0', '-p', 'boot-slots', '--features', 'native', '--bin', 'boot-update'],
                       cwd=ROOT, check=True)
        services.append('boot-update')
    mic = args.mic or args.mic_check is not None
    if mic:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                        '--config', 'profile.release.debug=0', '-p', 'apple-aop', '--features', 'native', '--bins'],
                       cwd=ROOT, check=True)
        services += ['apple-aop'] + (['mic-service-check'] if args.mic_check is not None else [])
    for name in services:
        target = directory / name
        target.write_bytes(compact((native / name).read_bytes()))
        modules[name] = target
    if args.audio:
        target = directory / 'dross-speaker-model'
        target.write_bytes(compact(args.audio.read_bytes()))
        modules['dross-speaker-model'] = target
    if args.quake:
        modules.pop('oscar-quakegl', None)
        # The catalog's list for an image with the AGX owner: Quake is the native one (desktop/oscar/catalog.toml).
        listing = out / 'apps.conf'
        listing.write_bytes(app_catalog.apps_conf('hallow', {'agx'} | ({'browser'} if 'oscar-browser-window' in modules else set())))
        modules['apps.conf'] = listing
    for option, name in [(args.windowd_gpu, 'oscar-windowd-gpu'), (args.vkcheck, 'oscar-vkcheck'), (args.quake, 'oscar-quake')]:
        if not option:
            continue
        payload = option.read_bytes()
        if payload[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<HH', payload, 16) != (2, 183):
            parser.error(f'{name}: expected a static AArch64 executable')
        target = directory / name
        target.write_bytes(compact(payload))
        modules[name] = target
    if args.vulkan_driver:
        payload = args.vulkan_driver.read_bytes()
        if payload[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<HH', payload, 16) != (3, 183):
            parser.error('--vulkan-driver: expected an AArch64 driver module (ET_DYN)')
        target = directory / 'vulkan-honeykrisp'
        target.write_bytes(payload)
        modules['vulkan-honeykrisp'] = target
    if args.screenshot_port:
        subprocess.run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'aarch64-unknown-none',
                        '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-screenshot'], cwd=ROOT, check=True)
        target = directory / 'oscar-screenshot'
        target.write_bytes(compact((ROOT / 'desktop/target/aarch64-unknown-none/release/oscar-screenshot').read_bytes()))
        modules['oscar-screenshot'] = target
    if args.wifi:
        sys.path.insert(0, str(ROOT / 'aarch64/apple'))
        from wifi_firmware import module as wifi_module
        wifi_firmware, _ = wifi_module(args.wifi_firmware)
    camera_record = None
    if args.camera_check is not None:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config', 'profile.release.debug=0',
                        '-p', 'oscar-camera', '--features', 'native', '--bin', 'camera-check'], cwd=ROOT, check=True)
        target = directory / 'camera-check'
        target.write_bytes(compact((native / 'camera-check').read_bytes()))
        modules['camera-check'] = target
    if args.camera or args.camera_test is not None:
        sys.path.insert(0, str(ROOT / 'aarch64/apple'))
        from camera_calibration import calibration
        camera_calibration, camera_record = calibration(args.camera_daemon)
    # A nonblocking snapshot is also usable from SSH after windowd owns the screen; logd keeps the log on the disk.
    for tool in ['kmsg', 'logd']:
        subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / f'unix/probe/{tool}.c'), '-o', str(out / tool)],
                       env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    if mic:
        # The shell's microphone meter: it opens /dev/microphone, which asks the user.
        meter = out / 'mic-level'
        subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/mic-level.c'), '-o', str(meter), '-lm'],
                       env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    with tarfile.open(modules['rootfs.tar'], 'a', format=tarfile.USTAR_FORMAT) as archive:
        for tool in ['kmsg', 'logd']:
            archive.add(out / tool, arcname=f'usr/bin/{tool}')
        if mic:
            archive.add(meter, arcname='usr/bin/mic-level')
        resolv = f'nameserver {args.dns or args.gateway}\noptions timeout:2 attempts:2\n'.encode()
        entry = tarfile.TarInfo('etc/resolv.conf')
        entry.mode, entry.size = 0o644, len(resolv)
        archive.addfile(entry, io.BytesIO(resolv))
        if args.writable_files_root:
            # ship.py writes /oscar/bin/VERSION/NAME and /oscar/apps.conf; the root keeps its own /oscar/bin programs.
            for name in [f'oscar/bin/{PROTOCOL_VERSION}', 'oscar/apps.conf']:
                entry = tarfile.TarInfo(name)
                entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, f'/disk{PROGRAMS_ROOT}/' + name.removeprefix('oscar/'), 0o777
                archive.addfile(entry)
        if camera_record:
            entry = tarfile.TarInfo(CAMERA_CALIBRATION[1:])
            entry.mode, entry.size = 0o444, len(camera_calibration)
            archive.addfile(entry, io.BytesIO(camera_calibration))
        if args.wifi:
            entry = tarfile.TarInfo('usr/lib/dross/firmware/wifi-4387.bin')
            entry.mode, entry.size = 0o444, len(wifi_firmware)
            archive.addfile(entry, io.BytesIO(wifi_firmware))
    conf = out / 'init.conf'
    conf.write_text(configuration((inputs / 'init.conf').read_text(), args.address, args.gateway,
                                  args.dns or args.gateway, args.start, args.writable_files_root, args.filesystem_uuid, args.agx, args.browser_url,
                                  args.wifi, args.wifi_check, args.dcp, bool(args.windowd_gpu), args.screenshot_port,
                                  audio=bool(args.audio), vkcheck=bool(args.vkcheck), observe=args.observe, mic=mic, mic_check=args.mic_check, mic_restart=args.mic_restart_check,
                                  quake=bool(args.quake), quake_demo=args.quake_demo, vulkan_driver=bool(args.vulkan_driver),
                                  wifi_netd=args.wifi_netd, soak_minutes=args.soak_minutes,
                                  lid_suspend=not args.no_lid_suspend, tailscale=args.tailscale,
                                  camera=args.camera, camera_test=args.camera_test, camera_check=args.camera_check,
                                  camera_settings=args.camera_settings, boot_update=args.boot_update))
    modules.update({'init.conf': conf, 'tpmtfw-j413.bin': args.firmware.resolve()})
    # Keep the loader ABI fixed: late services load through the existing immutable Unix root.
    root_records = root_manifest({name: path.read_bytes() for name, path in modules.items()})
    relocated, text = relocate({name: path.read_bytes() for name, path in modules.items()}, conf.read_text(),
                               APPLE_SERVICES + tuple(n for n in WIFI_SERVICES + AOP_SERVICES + CAMERA_SERVICES + BOOT_UPDATE_SERVICES
                                                      if n in modules))
    conf.write_text(text)
    for name in list(modules):
        if name not in relocated:
            del modules[name]
    modules['rootfs.tar'].write_bytes(relocated['rootfs.tar'])
    pack(out / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    shutil.copyfile(ROOT / 'target/dross-aarch64.Image', out / 'kernel.Image')
    provenance = {
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT, text=True)),
        'application_source': manifest['source_sha'], 'board': 'apple,j413', 'usb_partition': 2,
        'usb_writable': bool(args.writable_files_root), 'usb_files_root': args.writable_files_root or '/',
        'usb_filesystem_uuid': str(args.filesystem_uuid) if args.filesystem_uuid else None,
        'network': str(args.address), 'start': args.start, 'agx': args.agx, 'mic': mic, 'mic_check': args.mic_check, 'browser_url': args.browser_url, 'dcp': args.dcp,
        'camera': args.camera, 'camera_test': args.camera_test, 'camera_check': args.camera_check,
        'camera_calibration': camera_record,
        'windowd_gpu': hashlib.sha256(args.windowd_gpu.read_bytes()).hexdigest() if args.windowd_gpu else None,
        'quake': hashlib.sha256(args.quake.read_bytes()).hexdigest() if args.quake else None,
        'root_services': root_records,
        'modules': {name: {'bytes': path.stat().st_size, 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
                    for name, path in modules.items()},
        'files': {name: {'bytes': (out / name).stat().st_size, 'sha256': hashlib.sha256((out / name).read_bytes()).hexdigest()}
                  for name in ['kernel.Image', 'desktop.bundle']},
    }
    (out / 'manifest.json').write_text(json.dumps(provenance, indent=2) + '\n')
    print(out)


if __name__ == '__main__':
    main()
