#!/usr/bin/env python3
"""Build an isolated LCD Deck desktop image. Never stages USB or selects a boot."""
import argparse
import io
import ipaddress
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import tarfile
import sys
from build import ROOT, package, run, boot_return_policy

sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog
import browser_input
import desktop_graph
from local_inputs import refuse_external
import package_apps
import x86_tools
import pi_runtime

OUT = ROOT / 'target/deck-desktop'
FW_NAMES = ['sdma', 'pfp', 'me', 'ce', 'mec', 'mec2', 'rlc', 'asd', 'toc', 'dmcub']
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
WEBB3_SERVER = 'webb3.tdf.sh:443'
# Linux programs reach the GPU through gpud: libgpud_drm.so under the image's Mesa (RADV).
GRAPHICS = dict(LD_LIBRARY_PATH='/usr/lib:/lib', LD_PRELOAD='/usr/lib/libgpud_drm.so',
                VK_DRIVER_FILES='/usr/share/vulkan/icd.d/radeon_icd.x86_64.json')
# With --six, Six's project and tools are on the --data disk. fsd gives Six the project from there and Linux programs see it under /disk, so
# these two have to name one place.
SOURCE_ON_DISK, SOURCE_PATH = '/src', '/disk/src'
TOOLS_PATH = '/disk/tools'
# What linux/selfhost/fetch.py makes, to unpack under tools/ on the disk.
TOOL_TARS = ['rust.tar', 'alpine-cc.tar', 'rust-analyzer.tar']
# Whole directories, as tools look for what's in them by path.
TOOL_DIRECTORIES = ['usr/include', 'usr/lib/gcc', 'usr/libexec/gcc', 'usr/libexec/git-core', 'usr/share/git-core',
                    'usr/x86_64-alpine-linux-musl']
# Scoped OpRegion grants used by the LCD Deck on F7A0133. The service
# rejects any access outside these ranges; readiness is required before DMA.
ACPI_PORTS = [(0x62, 1), (0x66, 1), (0x64, 1), (0x6c, 1), (0x72, 2),
              (0x80, 4), (0xb0, 2), (0x400, 0x80), (0xc00, 2), (0xcd6, 2), (0xcd8, 8)]
ACPI_REGIONS = [(0x7cf3e000, 0x1000), (0x7cef5000, 0x2000), (0x7cf68000, 0x11000),
                (0x7cef8000, 0x2000), (0x7cae6000, 0x1000), (0xfe700000, 0x1000),
                (0xfed80000, 0x2000), (0xfedd5000, 0x1000), (0xfec13000, 0x1000),
                (0xfedc0000, 0x1000), (0xf8000000, 0x700000)]


def validate_wifi_credentials(path):
    """Validate a prepacked DWFI object without formatting any payload bytes."""
    status = path.stat()
    if status.st_uid != os.getuid() or status.st_mode & 0o077:
        raise ValueError('Wi-Fi credential file must be yours with no group/other access')
    if not 29 <= status.st_size <= 115:
        raise ValueError('invalid private Wi-Fi credential object')
    data = path.read_bytes()
    if (len(data) != status.st_size or data[:4] != b'DWFI' or data[4] != 1
            or data[5] not in (1, 2) or data[6:8] != b'US' or data[8] != 48
            or not 1 <= data[9] <= 32 or data[11] or data[18:20] != b'\0\0'
            or data[12] & 1 or len(data) != 20 + data[9] + data[10]
            or (data[5] == 1 and (not 8 <= data[10] <= 63 or b'\0' in data[20 + data[9]:]))
            or (data[5] == 2 and data[10] != 32)):
        raise ValueError('invalid private Wi-Fi credentials; only US/channel48 is supported')


def tool_links(tar_names, taken):
    """What the root needs to reach the tools on the disk: symbolic links, by the names six-run's PATH and the tools themselves look for, to
    what's there. `tar_names` are what's in the tool tars and `taken` what the root has already. With no disk, they lead nowhere and a
    tool is simply not installed."""
    links = {name: f'{TOOLS_PATH}/{name}' for name in TOOL_DIRECTORIES if name not in taken}
    links.update(x86_tools.root_links(tar_names, taken))
    return links


def tool_library_path():
    """musl's own list of where libraries are, then the disk's. The root's copies come first, as its programs were tested with those."""
    return f'/lib\n/usr/local/lib\n/usr/lib\n{TOOLS_PATH}/usr/lib\n{TOOLS_PATH}/lib\n'.encode()


def network_driver_lines(args):
    wifi = getattr(args, 'wifi_credentials', None) is not None
    data = getattr(args, 'data', False)
    full = not getattr(args, 'check', False)
    lines = ['channel disk', 'mount data /disk'] if data else []
    if full:
        lines += ['channel services', 'channel netadmin']
        if data:
            lines += ['channel fsadmin', 'channel fsready']
        lines += ['broker @netadmin=admin/net ' + ('@fsadmin=admin/files ' if data else '')
                  + '@services=view/desktop %rules/desktop='
                  + ('files:files,source:files,' if data else '') + 'net/connect:network']
    sd = getattr(args, 'sd_data', False)
    if sd:
        lines.append(f'native sdhcid @disk=block @module/sdhcid=self-image %source={args.source_sha} '
                     f'%module-sha={args.sd_module_sha} %module-bytes={args.sd_module_bytes}')
    lines += ['native usbd ' + ('@disk=block ' if data and not sd else '') + ('' if wifi else '@ethernet=ethernet ')
              + '@seat=seat %width=1280 %height=800']
    if data:
        lines.append('native fsd @disk=block @data=service ' +
                     ('@fsadmin=services @fsready=ready %files-root=/home %source-root=/src ' if full else '') +
                     ('%epoch=$boot-epoch ' if full else '') + '%writable=1' + (' %uuid=ea51d279-682c-45ac-bc9f-e19915151515' if sd else ''))
    if wifi:
        lines.append('native deck-wifi @ethernet=ethernet '
                     '@module/rtw8822c_fw.bin=file/rtw8822c_fw.bin '
                     '@module/wifi.credentials=wifi/credentials '
                     '%wifi-mode=station %wifi-country=US %wifi-channel=48')
    return lines


def font_grants():
    return ' '.join(f'@module/{name}=file/{name}' for name in FONTS)


def native_gpu_grants(args):
    if args.profile == 'deck':
        firmware = [(args.firmware / f'vangogh_{name}.bin', f'amdgpu/vangogh_{name}.bin') for name in FW_NAMES]
    else:
        firmware = [(path, f'{path.parent.name}/{path.name}') for path in mac_firmware(args.firmware)]
    grants = ['@acpi-vfct=vfct']
    for path, name in firmware:
        grants += [f'@/lib/firmware/{name}=firmware/{name}', f'%firmware-size/{name}={path.stat().st_size}']
    if args.profile == 'deck':
        discovery = ROOT.parent / 'driver/platform/tests/data/steamdeck-lcd-discovery.bin'
        grants += ['@/discovery.bin=discovery', f'%discovery-size={discovery.stat().st_size}']
    return ' '.join(grants)


def grant_vulkan_driver(conf):
    """Give the Vulkan driver module (toolchain/driver-module) to each native program granted a gpud connection;
    programs that start GPU programs pass it on. BusyBox-started Linux programs use Alpine's Mesa instead."""
    gpu = re.compile(r'@\S+=gpu(\s|$)')
    granted = [line + ' @module/vulkan-radv=vulkan-driver'
               if re.match(r'(native|native-check|check) ', line) and not re.match(r'(check|start) busybox ', line)
               and gpu.search(line) else line
               for line in conf]
    # The launcher looks for a shipped bin/VERSION/vulkan-radv before using this one.
    return [line + ' %graphics-provider=gpud-vulkan %vulkan-driver=vulkan-radv'
            if line.startswith('native oscar-launcher ') and 'vulkan-driver' in line
            else line for line in granted]


def gpu_clients(names):
    """A gpud connection for each program named: init.conf's channels, and gpud's ends of them. A program gets the
    other end as `gpu`, `@NAME=gpu`."""
    return [f'channel {name}' for name in names], ' '.join(f'@{name}=client' for name in names)


# trashcan on the Mac Pro, in the data tree (--trashcan) as on Indite's data volume: the engine and its model.
TRASHCAN = 'trashcan/trashcan'
TRASHCAN_MODEL = 'models/qwen3.5-9b/Qwen3.5-9B-trashcan-Q4_0.gguf'
TRASHCAN_MTP = 'models/qwen3.5-9b/mtp-Qwen3.5-9B-trashcan-Q4_0.gguf'


def mac_trashcan_enabled(args):
    existing = getattr(args, 'trashcan_in_place', False)
    supplied = getattr(args, 'trashcan', None)
    if existing and (args.profile != 'indite' or args.check or not args.data or supplied):
        raise ValueError('--trashcan-in-place requires a full Mac --data image without --trashcan DIR')
    return args.profile == 'indite' and (existing or bool(supplied) or
        (args.check and args.data))


# Once trashcan has read its model, one request to its Responses API; the reply goes to the log.
TRASHCAN_CHECK = '''#!/bin/sh
# Asks trashcan once a second until it answers. This BusyBox's wget has no --header, its nc no -w, and timeout
# needs fork, which unixd lacks; so plain HTTP/1.0 through nc, which returns when the server closes. A refused
# connection returns at once; init's check-timeout bounds an answer that never comes.
body='{"input":"Name three colours of the rainbow.","max_output_tokens":24}'
for i in $(seq 1 90); do
    for host in 127.0.0.1; do
        reply=$(printf 'POST /v1/responses HTTP/1.0\\r\\nHost: 127.0.0.1\\r\\nContent-Type: application/json\\r\\nContent-Length: %s\\r\\n\\r\\n%s' "${#body}" "$body" | nc $host 8000 2>&1)
        code=$?
        case "$reply" in *output_text*)
            echo "trashcan-check: $host answered at $(cut -d' ' -f1 /proc/uptime) s: $(echo "$reply" | tail -c 400)"
            exit 0 ;;
        esac
        [ $((i % 10)) = 1 ] && echo "trashcan-check: $host:8000 at $(cut -d' ' -f1 /proc/uptime) s: exit $code $(echo "$reply" | tail -c 200)"
    done
    sleep 1
done
echo "trashcan-check: no answer"
exit 1
'''


def trashcan_line(environment, channels, data='/disk'):
    """trashcan on both D700s with the image's Mesa, its Responses API on port 8000 of every address the machine has
    (the wired one is from DHCP); `data`: where the volume is."""
    # The SDK-aware engine consumes Bootstrap before DRM and retains its private
    # stop channel. Only legacy compatibility programs use the shim's reader.
    environment = ' '.join(word for word in environment.split() if word != 'GPUD_CHANNEL=bootstrap')
    return (f'start busybox {channels} %graphics-owner=trashcan env {environment} HOME=/root RUST_LOG=info {data}/{TRASHCAN} serve {data}/{TRASHCAN_MODEL} '
            f'--mtp {data}/{TRASHCAN_MTP} --host 0.0.0.0 --port 8000')


def session_check_line(geometry, values, retain_seat=False):
    seat = '@+seat' if retain_seat else '@seat'
    return (f'native-check oscar-sessioncheck 0 @display=display @+scanout=scanout {seat}=input @gpu-sessioncheck=gpu '
            '@module/oscar-session=session @module/oscar-terminal=terminal-image '
            '@module/oscar-windowd-gpu=windowd-gpu @module/unix-terminal-bridge=terminal-bridge '
            f'{font_grants()} {geometry} {values}')


# ACPI NVS pages the S3 fixture's ACPI checks read (results/deck-20261105-power/dc-m-cycles/init-cycles.conf).
NVS_CPNV = 0x7cf78000
NVS_CPM = 0x7cf7a000


def s3_lines(conf, args, geometry, values):
    """--s3-cycles: give the drivers private power channels, park storage, start the session, then let powerd
    take the machine through N real S3 cycles (user/powerd/POWER.md) before the reboot."""
    def power(head, match, channel, grant):
        """Grants `channel` as `grant` to the one line starting with `head` and containing `match`."""
        lines = [i for i, line in enumerate(conf) if line.startswith(head) and match in line]
        if len(lines) != 1:
            raise ValueError(f'expected one {head!r} line with {match!r}')
        conf[lines[0]] = conf[lines[0]].replace(head, f'{head}@{channel}={grant} ', 1)
        conf.insert(lines[0], f'channel {channel}')
    power('native usbd ', '@ethernet=ethernet', 'usb-power0', 'power')
    power('native usbd ', '%controller=0x0404', 'usb-power1', 'power')
    power('native deck-input ', '', 'touch-power', 'power')
    power('native gpud ', '', 'gpu-supervisor', 'supervisor')
    seconds = 390 + 120 * args.s3_cycles
    conf[:] = [f'native deck-watchdog @watchdog=resource/physical %seconds={seconds}'
               if line.startswith('native deck-watchdog') else line for line in conf]
    conf += [
        'channel storage-ready', 'native deck-park @storage-ready=ready',
        'require storage-ready 45000 6465636b2d7061726b2073746f726167652d72656164790a',
        'native-check acpi-nvscheck 0 @nvs-cpnv=cpnv @nvs-cpm=cpm',
        f'check oscar-scanoutcheck 0 @display=display @+scanout=scanout @gpu-scanoutcheck=gpu '
        f'@module/oscar-windowd-gpu=windowd-gpu {geometry} {values}',
        'channel window-power',
        'start unix-terminal-bridge @terminal=terminal %columns=87 %rows=24',
        'native oscar-session @display=display @scanout=scanout @seat=input @terminal=terminal @window-power=power '
        '@gpu-session=gpu @module/oscar-windowd-gpu=module/oscar-windowd-gpu @module/oscar-terminal=module/oscar-terminal '
        f'{font_grants()} %app=terminal %client-width=800 %client-height=500 {geometry} {values}',
        'sleep 15000',
        'channel platform-ready',
        'native powerd @platform-ready=ready @touch-power=touch @window-power=window @gpu-supervisor=gpu '
        '@usb-power0=usb0 @usb-power1=usb1 @acpi-power=acpi @pcid-power=pci-power @resource/system=system '
        f'%deck-s3-cycles={args.s3_cycles} %cpu=0',
        f'require platform-ready {120000 + 60000 * args.s3_cycles} 706f776572642073332072656164790a',
        'check busybox 0 cat /etc/dross-build.json',
        'reboot', f'sleep {check_observation_ms(args)}']


def check_observation_ms(args):
    # A cold8MiB Wi-Fi phase took46.8s in results/deck-20261104/boot113/host-proof/report.json.
    # Keep a finite window for the current ONET/SSH proof after desktop/PTY checks.
    # Otherwise long enough that the runner's log poll (an SSH call of up to 8 s, then 2 s: stability/mac_run.py)
    # sees the verdict before the reset.
    return 120000 if getattr(args, 'wifi_credentials', None) is not None else 20000


# --bench: the Mac Pro benchmark set (stability/RUN-MANIFEST.md, "Mac Pro benchmark"). Each result is a `BENCH` line in
# the log, or Quake's own `N frames T seconds F fps`, for stability/mac_bench.py.
BENCH_DIR = 'usr/share/dross/bench'
# The shell starts /bin/true by its path (so not the builtin) N times, REPS times over, timed with /proc/uptime's
# hundredths of a second. This BusyBox's date has no %N.
BENCH_FORK_EXEC = '''#!/bin/sh
n=$1 reps=$2
now() { read up rest < /proc/uptime; s=${up%.*} f=${up#*.}; echo $((s * 100 + ${f#0})); }
for rep in $(seq 1 $reps); do
    start=$(now)
    i=0
    while [ $i -lt $n ]; do /bin/true; i=$((i + 1)); done
    cs=$(($(now) - start))
    echo "BENCH fork-exec rep=$rep n=$n centiseconds=$cs us_each=$((cs * 10000 / n))"
done
'''
# MIB MiB from dd through a pipe to cat, REPS times over: a system-call and wake-heavy Linux workload.
BENCH_PIPE = '''#!/bin/sh
mib=$1 reps=$2
now() { read up rest < /proc/uptime; s=${up%.*} f=${up#*.}; echo $((s * 100 + ${f#0})); }
for rep in $(seq 1 $reps); do
    start=$(now)
    /bin/dd if=/dev/zero bs=65536 count=$((mib * 16)) 2>/dev/null | /bin/cat > /dev/null
    cs=$(($(now) - start))
    echo "BENCH pipe rep=$rep mib=$mib centiseconds=$cs"
done
'''
# PROCS shells each counting to ITERS at once, REPS times over: CPU-bound processes against the CPU count, where it shows
# how evenly the kernel spreads them. One shell alone first, for the time each would take with a CPU to itself.
BENCH_PARALLEL = '''#!/bin/sh
iters=$1 reps=$2
shift 2
now() { read up rest < /proc/uptime; s=${up%.*} f=${up#*.}; echo $((s * 100 + ${f#0})); }
for procs in "$@"; do
    for rep in $(seq 1 $reps); do
        start=$(now)
        i=0
        while [ $i -lt $procs ]; do
            /bin/busybox sh -c "j=0; while [ \\$j -lt $iters ]; do j=\\$((j + 1)); done" &
            i=$((i + 1))
        done
        wait
        echo "BENCH parallel rep=$rep procs=$procs iters=$iters centiseconds=$(($(now) - start))"
    done
done
'''
# Quake's `timedemo demo1`, then `quit` 1300 frames later: the demo is 969 frames, and Quake runs its commands' `wait`
# once a frame. It holds at the display's 60 Hz: Oscar's swapchain offers only FIFO, so vid_vsync 0 changes nothing
# (results/kernel-perf-20261109/mac-experiments/early-ssh-novsync). Quake must exit by itself before the reboot, as
# init's graphics drain refuses to end a running graphics owner (the launcher's `custody retained`), which would keep
# the machine in dross.
QUAKE_TIMEDEMO_CFG = ('alias w10 "' + '; '.join(['wait'] * 10) + '"\n'
                   + 'alias w100 "' + '; '.join(['w10'] * 10) + '"\n'
                   + 'timedemo demo1\n' + 'w100\n' * 13 + 'quit\n')
# The Mac Pro benchmark, before the reboot: whether Quake ended by itself, which native Quake logs as it exits
# (`oscar-quake: quit`). A native program isn't a Linux process, so nothing here can stop one that didn't; init's drain
# then reports it.
BENCH_QUAKE_DONE = '''#!/bin/sh
kmsg /tmp/quake-done.log
if grep -q 'oscar-quake: quit' /tmp/quake-done.log; then
    echo "BENCH quake-exit self=1"
else
    echo "BENCH quake-exit self=0"
fi
'''


# The Deck check's verdict on Quake, from its own log lines (desktop/quake/src/bin/oscar-quake/wsi.rs): the timedemo's
# result, frames that reached the window, all of them copied on the GPU into its imported surface and none by the
# CPU (the `oscar-quake: timing` lines count each 10 s on their own), and the quit it ends with.
QUAKE_CHECK_SCRIPT = 'usr/share/dross/quake-check.sh'
QUAKE_CHECK = '''#!/bin/sh
log=/tmp/quake-check.log
kmsg "$log"
grep -E '[0-9]+ frames +[0-9.]+ seconds +[0-9.]+ fps' "$log" || { echo "quake check: no timedemo result"; exit 1; }
awk '/oscar-quake: timing / {
    lines++
    for (i = 1; i <= NF; i++) { at = index($i, "="); if (at) sum[substr($i, 1, at - 1)] += substr($i, at + 1) }
}
END {
    printf "quake check: timing lines=%d shown=%d dropped=%d gpu_copied=%d cpu_copied=%d\\n", lines, sum["shown"], sum["dropped"], sum["gpu_copied"], sum["cpu_copied"]
    exit !(lines > 0 && sum["shown"] > 0 && sum["gpu_copied"] > 0 && sum["cpu_copied"] == 0)
}' "$log" || { echo "quake check: no frames shown, or some copied by the CPU"; exit 1; }
grep -q 'oscar-quake: quit' "$log" || { echo "quake check: Quake did not quit"; exit 1; }
echo "quake check: PASS"
'''


def quake_timedemo_files(quake_data, out):
    """The user's files for Quake's timedemo, in RAM: Quake/id1 with the player's pak0.pak and the timedemo's
    autoexec.cfg, as an ext4 image ram-assets serves read-only as `files`. No data volume is read or written."""
    import tempfile
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as temporary:
        id1 = Path(temporary) / 'Quake/id1'
        id1.mkdir(parents=True)
        shutil.copyfile(quake_data / 'id1/pak0.pak', id1 / 'pak0.pak')
        (id1 / 'autoexec.cfg').write_text(QUAKE_TIMEDEMO_CFG)
        mib = (id1 / 'pak0.pak').stat().st_size // (1 << 20) + 16
        out.unlink(missing_ok=True)
        subprocess.run(['mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096', '-O', '^has_journal,^orphan_file,^metadata_csum_seed',
                        '-E', 'lazy_itable_init=0', '-d', temporary, out, f'{mib}M'], check=True)
    return out.read_bytes()
# The fork/exec loop's size: N starts, REPS times.
BENCH_FORK_EXEC_N, BENCH_FORK_EXEC_REPS = 1000, 3
# The pipe's size and repetitions.
BENCH_PIPE_MIB, BENCH_PIPE_REPS = 1024, 3
# Each parallel shell's count, the repetitions, and the numbers of shells: one, the Mac Pro's 24 CPUs, and half again.
BENCH_PARALLEL_ITERS, BENCH_PARALLEL_REPS, BENCH_PARALLEL_PROCS = 300000, 3, (1, 24, 36)
# How long Quake has from the launcher's start to its quit, and the benchmark's GPU clock samples (ms apart) over that time.
QUAKE_TIMEDEMO_MS, BENCH_SENSOR_MS = 50000, 250


def quake_timedemo_lines(geometry, values, gpu, bus, control, before=()):
    """Quake's timedemo through the desktop's own session and launcher: the user's files in RAM and read-only, with
    Quake/id1 (quake_timedemo_files), which the launcher gives Quake as its folder; then `before`, the session on the
    gpud connections `GPU-session` and `GPU-launcher`, and the time Quake has to quit by itself. `control` is
    ram-assets' private stop channel."""
    return [
        f'native ram-assets %pci=none @module/quake-files=image @module/fsd=fsd @fsadmin=admin @fsready=ready @{control}=control '
            '%boot-epoch=$boot-epoch',
        'require fsready 60000 7265616479',
        'sleep 3000',
        *before,
        f'native oscar-session @display=display @seat=input @scanout=scanout @launch=launcher @{gpu}-session=gpu '
            f'@module/oscar-windowd-gpu=module/oscar-windowd-gpu {font_grants()} %app=none {geometry} {values}',
        'native oscar-launcher @launch=windowd @services=services @module/apps.conf=apps @module/oscar-quake=module/oscar-quake '
            f'{font_grants()} %start=quake {values} @{gpu}-launcher=gpu %gpu-backend=vulkan %gpu-bus={bus}',
        f'sleep {QUAKE_TIMEDEMO_MS}']


def quake_check(args):
    """Whether this image runs the Deck's Quake check: every Deck --check image but the S3 one."""
    return args.profile == 'deck' and args.check and not getattr(args, 's3_cycles', None)


def quake_check_lines(geometry, values):
    """The Deck check's GPU game: Quake's timedemo on the RADV driver module (quake_timedemo_lines), with the broker
    that gives the launcher the user's files, then QUAKE_CHECK's verdict from Quake's own log lines."""
    return ['channel services', 'channel fsadmin', 'channel fsready', 'channel quakefiles', 'channel launch',
            'broker @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files',
            *quake_timedemo_lines(geometry, values, 'gpu-quake', 4, 'quakefiles'),
            f'check busybox 0 sh /{QUAKE_CHECK_SCRIPT}']


def bench_lines(environment, geometry, values, gpuds, ssh):
    """--bench's init.conf, after the network and the source report: SSH, the kernel's timings, the fork/exec loop,
    the pipe, then both gpuds and Quake's timedemo through the desktop's own session and launcher, with D700 clock samples, and
    the CPU clocks again. SSH starts first so that a boot which resets midway leaves the runner its log; its polls
    showed no clear effect on the numbers (results/kernel-perf-20261109/mac-experiments/early-ssh-novsync)."""
    sensors = QUAKE_TIMEDEMO_MS // BENCH_SENSOR_MS
    return [
        ssh,
        'native-check selftest-bench 0 %mode=bench %pass=1 %cpu=0',
        f'check busybox 0 sh /{BENCH_DIR}/fork-exec.sh {BENCH_FORK_EXEC_N} {BENCH_FORK_EXEC_REPS}',
        f'check busybox 0 sh /{BENCH_DIR}/pipe.sh {BENCH_PIPE_MIB} {BENCH_PIPE_REPS}',
        f'check busybox 0 sh /{BENCH_DIR}/parallel.sh {BENCH_PARALLEL_ITERS} {BENCH_PARALLEL_REPS} '
        + ' '.join(map(str, BENCH_PARALLEL_PROCS)),
        *gpuds,
        # A Linux program's lines carry the name of the image it started as, here busybox, so the D700s take turns:
        # 02:00.0 for a second before anything draws, then 06:00.0, where Quake runs, until Quake has quit.
        *quake_timedemo_lines(geometry, values, 'gpu1', 6, 'benchfiles', before=[
            f'start busybox @gpu0-sensors=gpu env {environment} /usr/bin/drminfo gpud sensors 4 {BENCH_SENSOR_MS}',
            f'sleep {8 * BENCH_SENSOR_MS}',
            f'start busybox @gpu1-sensors=gpu env {environment} /usr/bin/drminfo gpud sensors {sensors} {BENCH_SENSOR_MS}']),
        f'check busybox 0 sh /{BENCH_DIR}/quake-done.sh',
        'native-check selftest-bench 0 %mode=clock %pass=2 %cpu=0',
        # The runner polls the log over SSH every few seconds, so this gives it several polls.
        'reboot', 'sleep 30000']


def load_boot_return_policy(args):
    path=getattr(args,'boot_return_policy',None)
    if path is None:return None
    if args.profile!='deck' or not args.sd_data or args.check:
        raise ValueError('--boot-return-policy requires a full Deck --sd-data desktop for its captured named EFI entry')
    return boot_return_policy.read_policy(path)


def check_init_conf(data):
    """Fail the build if init.conf exceeds a fixed capacity of init's (user/init/tools/init_conf_check.py)."""
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'user/init/tools'))
    import init_conf_check
    errors = init_conf_check.check(data.decode(errors='replace'))
    if errors:
        sys.exit('init.conf exceeds a fixed capacity:\n  ' + '\n  '.join(errors))


def boot_modules(args):
    data=getattr(args,'boot_return_data',None)
    if data is not None:
        return {'boot.return':data}
    # A normal Mac image can be chainloaded from ext4 without firmware filesystem access.
    if getattr(args, 'profile', 'deck') == 'indite' and not args.check:
        return {}
    return {'boot.trace':b'1\n'}


def main(profile="deck"):
    global OUT
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--firmware', type=Path, required=True, help='captured firmware directory')
    parser.add_argument('--host-key', type=Path, required=True, help='dedicated Dropbear host key')
    parser.add_argument('--authorized-key', type=Path, required=True, help='development SSH public key')
    parser.add_argument('--hostname', type=desktop_graph.hostname,
                        help='the name the machine\'s DHCP requests carry, if it isn\'t the platform\'s (deck, indite)')
    parser.add_argument('--check', action='store_true', help='bounded presentation checks, then reboot')
    parser.add_argument('--power-off', action='store_true',
                        help='with --check: power the machine off (ACPI S5) at the end instead of rebooting')
    parser.add_argument('--bench', action='store_true',
                        help='Mac Pro, with --check and --quake-data: the benchmark set instead of the checks, then reboot')
    parser.add_argument('--s3-cycles', type=int, metavar='N',
                        help='with --check --display-core: N real S3 cycles through powerd after the checks, then reboot')
    parser.add_argument('--pm-probe', action='store_true', help='kernel with pm-probe: S3 stages and log lines in CMOS (deck/pm-marks.py)')
    parser.add_argument('--data', action='store_true', help="mount the USB disk's ext4 partition at /disk")
    parser.add_argument('--boot-return-policy', type=Path, help='frozen boot.return from stability/boot_return_policy.py; full named-SD image only')
    parser.add_argument('--sd-data', action='store_true', help='mount the prepared microSD data partition at /disk')
    parser.add_argument('--six', action='store_true', help='include compiler, Git and language tools in the prepared data tree')
    parser.add_argument('--pi-runtime', type=Path, help='immutable Pi runtime.tar for the prepared data tree')
    parser.add_argument('--pi-runtime-sha256', help='recorded SHA-256 of --pi-runtime')
    parser.add_argument('--quake-data', type=Path, help='private directory containing id1/pak0.pak')
    parser.add_argument('--source-tree', type=Path, help='source to copy into the prepared /src; defaults to this checkout')
    parser.add_argument('--source-sha', default=os.getenv('DROSS_SOURCE_SHA'), help='verified 40-character commit of the source archive')
    parser.add_argument('--proxy', help='numeric SOCKS5 proxy IPv4:port for webb3; enrollment is separate')
    parser.add_argument('--webb3', default=WEBB3_SERVER, help='webb3 TLS server name and port')
    parser.add_argument('--webb3-at', help='numeric server IPv4:port when connecting without a resolver or proxy')
    parser.add_argument('--wifi-credentials', type=Path, help='private prepacked US/channel48 DWFI file')
    parser.add_argument('--display-core', action='store_true', help='take over the display with Display Core')
    parser.add_argument('--start', default='terminal',
                        help="apps the desktop opens when it starts, by their catalog IDs separated by commas (default terminal)")
    parser.add_argument('--browser-url', help='the page Browser opens instead of a blank one, e.g. with --start browser')
    parser.add_argument('--trashcan', type=Path, help=f'Mac Pro: a directory holding {TRASHCAN}, {TRASHCAN_MODEL} and {TRASHCAN_MTP}, '
                        'for the data tree')
    parser.add_argument('--trashcan-in-place', action='store_true',
                        help='Mac Pro: start the verified server and models already installed on the data volume')
    browser_input.add_arguments(parser, 'x86_64')
    args = parser.parse_args()
    listed = {entry.id for entry in app_catalog.platform(profile).entries if entry.listed}
    starts = args.start.split(',')
    if len(starts) != len(set(starts)) or not set(starts) <= listed:
        parser.error('--start takes unique catalog IDs separated by commas: ' + ', '.join(sorted(listed)))
    if args.browser_url and not re.fullmatch(r'https?://\S{1,2000}', args.browser_url):
        parser.error('--browser-url takes an absolute http(s) URL without spaces')
    if not args.check or (args.check and (args.data or args.sd_data) and args.quake_data is not None):
        # An image with the desktop's apps carries the browser.
        browser_input.resolve(parser, args, 'x86_64')
    for name, value in vars(args).items():
        if isinstance(value, Path):
            refuse_external(value, '--' + name.replace('_', '-'))
    for name in ('MESA', 'QUAKE_DATA'):
        refuse_external(os.environ.get(name), name)
    args.profile = profile
    if args.s3_cycles is not None and (profile != 'deck' or not args.check or not args.display_core
                                       or not 1 <= args.s3_cycles <= 10 or args.data or args.wifi_credentials):
        parser.error('--s3-cycles N (1-10) is for a Deck --check --display-core image without --data or Wi-Fi')
    if args.bench and (profile != 'indite' or not args.check or args.data or args.sd_data or not args.quake_data
                       or args.trashcan or args.trashcan_in_place or args.six or args.pi_runtime):
        parser.error('--bench is for a Mac --check image with --quake-data and no data volume')
    if quake_check(args) and not args.quake_data:
        parser.error('a Deck --check runs Quake\'s timedemo: give --quake-data DIR, holding id1/pak0.pak')
    if args.sd_data:
        args.data = True
        if profile != 'deck' or not re.fullmatch('[0-9a-f]{40}', args.source_sha or ''):
            parser.error('--sd-data needs the Deck profile and verified --source-sha')
    args.pi = None
    if args.pi_runtime or args.pi_runtime_sha256:
        if not args.pi_runtime or not args.pi_runtime_sha256 or not args.data or args.check:
            parser.error('Pi needs --pi-runtime, --pi-runtime-sha256 and a full --data or --sd-data image')
        try:
            args.pi = pi_runtime.PiRuntime(args.pi_runtime, args.pi_runtime_sha256)
        except (OSError, ValueError, tarfile.TarError) as error:
            parser.error(str(error))
    try:
        args.boot_return_data = load_boot_return_policy(args)
        mac_trashcan_enabled(args)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    if profile == 'indite':
        OUT = ROOT / 'target/mac-desktop'
        if args.wifi_credentials or args.display_core:
            parser.error('Mac packaging has no Wi-Fi or Display Core')
    if args.trashcan and (profile != 'indite' or args.check or
                          not all((args.trashcan / name).is_file() for name in (TRASHCAN, TRASHCAN_MODEL, TRASHCAN_MTP))):
        parser.error(f'--trashcan is for the full Mac desktop and needs {TRASHCAN}, {TRASHCAN_MODEL} and {TRASHCAN_MTP}')
    for name in ['proxy', 'webb3_at']:
        address = getattr(args, name)
        if address:
            try:
                host, port = address.rsplit(':', 1)
                ipaddress.IPv4Address(host)
                if not 1 <= int(port) <= 65535:
                    raise ValueError('invalid port')
            except ValueError:
                parser.error(f'--{name.replace("_", "-")} needs numeric IPv4:port')
    if not args.webb3 or any(c.isspace() for c in args.webb3):
        parser.error('--webb3 needs one server name and port')
    if not args.check and not re.fullmatch('[0-9a-f]{40}', args.source_sha or ''):
        parser.error('the full desktop needs --source-sha from its verified source archive')
    if not args.check and (not args.data or not args.quake_data):
        parser.error('the full desktop needs --data and --quake-data')
    if args.six and (not args.data or args.check):
        parser.error('--six needs --data, and has no bounded check')
    if args.wifi_credentials:
        try:
            validate_wifi_credentials(args.wifi_credentials)
        except (OSError, ValueError) as error:
            parser.error(str(error))
        os.umask(0o077)
        OUT = ROOT / 'target/deck-desktop-wifi-private'
        if OUT.is_symlink():
            parser.error('private Wi-Fi output must not be a symlink')
        OUT.mkdir(parents=True, exist_ok=True, mode=0o700)
        OUT.chmod(0o700)
    firmware = [args.firmware / f'vangogh_{n}.bin' for n in FW_NAMES] if profile == 'deck' else mac_firmware(args.firmware)
    for path in [args.host_key, args.authorized_key, *firmware]:
        if not path.is_file():
            parser.error(f'Missing input: {path}')
    if args.wifi_credentials and not (args.firmware / 'rtw8822c_fw.bin').is_file():
        parser.error(f'Missing Wi-Fi firmware: {args.firmware / "rtw8822c_fw.bin"}')
    OUT.mkdir(parents=True, exist_ok=True)
    run(['python3', ROOT / 'deck/fetch-mesa.py'])
    mesa = ROOT / 'target/deck-mesa/rootfs'
    # The Unix build supplies the pinned static BusyBox, Dropbear, PTY bridge
    # and Netstack3 service. Its test identities are not copied into this image.
    run(['python3', ROOT / 'unix/build.py'])
    driver = ROOT.parent / 'driver'
    run(['python3', ROOT / 'toolchain/mesa/build.py', '--jobs', '4'])
    run(['python3', ROOT / 'toolchain/build.py', driver / 'gpud/Cargo.toml', '--bin', 'gpud'])
    desktop = ROOT / 'desktop'
    environment = dict(os.environ, DROSS_MUSL_LIBC=str(mesa / 'lib/ld-musl-x86_64.so.1'))
    subprocess.run(['sh', 'gpu/build-musl.sh'], cwd=desktop, env=environment, check=True)
    run(['python3', desktop / 'gpu/build-native.py'])
    # Quake is native, on the granted driver module (desktop/quake/README.md).
    run(['python3', desktop / 'quake/build-native.py', '--arch', 'x86_64'])
    sysroot = subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip()
    environment.update(CC=str(desktop / 'target/gpu-musl/tools/cc'),
        OSCAR_MUSL_SHARED=environment['DROSS_MUSL_LIBC'],
        OSCAR_MUSL_UNWIND=f'{sysroot}/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libunwind.a')
    subprocess.run(['sh', 'client/build.sh', str(OUT / 'client')], cwd=driver, env=environment, check=True)
    run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O2',
         ROOT / 'deck/logdump.c', '-o', OUT / 'logdump'])
    target = OUT / 'cargo'
    if args.wifi_credentials:
        subprocess.run(['cargo', 'build', '--release', '--features', 'native',
            '--target', 'x86_64-unknown-none', '--target-dir', str(OUT / 'wifi-cargo')],
            cwd=driver / 'wifi', check=True)
    run(['cargo', 'build', '-p', 'dross', '--features', 'unix,pm-probe' if args.pm_probe else 'unix', '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', target])
    if args.bench:
        run(['cargo', 'build', '-p', 'selftest', '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    if args.bench or quake_check(args):
        # Quake's timedemo files in RAM (quake_timedemo_files).
        run(['cargo', 'build', '-p', 'rv-storage', '--bin', 'ram-assets', '--release', '--target', 'x86_64-unknown-none',
             '--target-dir', OUT / 'ram-assets-cargo'])
    if args.s3_cycles:
        run(['cargo', 'build', '-p', 'deck-park', '--features', 'native', '--release',
             '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '-p', 'init', '-p', 'pcid', '-p', 'usbd', '-p', 'deck-watchdog', '-p', 'dross-unixd', '-p', 'fsd',
         '-p', 'powerd', '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    if args.sd_data:
        run(['cargo', 'build', '--manifest-path', ROOT / 'user/sdhcid/Cargo.toml', '--features', 'native',
             '--bin', 'sdhcid', '--release', '--target', 'x86_64-unknown-none', '--target-dir', OUT / 'sd-cargo'],
            env={**os.environ, 'DROSS_BUILD_SHA': args.source_sha, 'DROSS_SOURCE_SHA': args.source_sha})
    # The Mac's network broker runs in its checks too, and the Deck's Quake check has one.
    if not args.check or profile == 'indite' or quake_check(args):
        run(['cargo', 'build', '-p', 'dross-serviced', '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '-p', 'deck-input', '-p', 'deck-power', '-p', 'acpid', '--features', 'native',
         '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native',
         '--features', 'native', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-trash',
         '--features', 'app', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-launcher',
         '--features', 'native', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    if args.six:
        run(['python3', ROOT / 'linux/selfhost/fetch.py'])
    if not args.check:
        if profile == 'deck':
            run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-keyboard',
                 '--features', 'native', '--bins', '--release', '--target', 'x86_64-unknown-none'])
        # A desktop image's own programs and the catalog's native ones are linked against one shared toolkit
        # (desktop/tools/toolkit.py), a module of its own; the programs hold all of them, and oscar-toolkit.
        own = [('oscar-desktop-native', 'oscar-session'), ('oscar-desktop-native', 'oscar-windowd'),
               ('oscar-launcher', 'oscar-launcher'), *([('oscar-keyboard', 'oscar-keyboard')] if profile == 'deck' else [])]
        shared = dict(toolkit=OUT / 'toolkit',
                      desktop={name: ['-p', crate, '--features', 'native', '--bin', name] for crate, name in own})
        args.programs = package_apps.build(OUT, source_sha=args.source_sha, platform=profile,
                                          musl_libc=mesa / 'lib/ld-musl-x86_64.so.1', browser=args.browser,
                                          **(shared if is_desktop(args) else {}))
        package_apps.data_tree(OUT, quake=args.quake_data,
                               source=args.source_tree or ROOT.parent, tools=args.six,
                               musl_libc=mesa / 'lib/ld-musl-x86_64.so.1', pi=args.pi, platform=profile)
        if args.pi is not None:
            shutil.copyfile(args.pi.path, OUT / 'pi-runtime-data.tar')
            if pi_runtime.digest(OUT / 'pi-runtime-data.tar') != args.pi.sha256:
                raise ValueError('copied Pi data archive checksum mismatch')
            (OUT / 'pi-runtime-manifest.json').write_text(json.dumps(args.pi.record, indent=2) + '\n')
        if args.trashcan:
            for name in (TRASHCAN, TRASHCAN_MODEL, TRASHCAN_MTP):
                (OUT / 'data-root' / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(args.trashcan / name, OUT / 'data-root' / name)
    if profile == 'indite':
        # ethd as a native program, an init `service` (driver/ethd: restarts with the stack keeping its channel).
        run(['python3', ROOT / 'toolchain/build.py', driver / 'ethd/Cargo.toml', '--bin', 'ethd'])
        stage_mac(args, mesa, target)
    else:
        stage(args, mesa, target)


def is_desktop(args):
    """A desktop image (not a check, S3 or bench image): its init.conf is the one desktop graph."""
    return not args.check and not getattr(args, 'bench', False) and getattr(args, 's3_cycles', None) is None


def acpi_lines():
    """The Deck's ACPI I/O ports and memory regions, acpid, and the wait for it."""
    lines = [f'ioport acpi-port{i} {address:#x} {size:#x}' for i, (address, size) in enumerate(ACPI_PORTS)]
    lines += [f'physical acpi-region{i} {address:#x} {size:#x}' for i, (address, size) in enumerate(ACPI_REGIONS)]
    grants = ['@acpi=firmware', '@acpi-ready=ready', '%stage=initialize', '%cpu=0', '%ecam=$ecam']
    grants += [f'@acpi-port{i}=ports/{address:#x}/{size:#x}' for i, (address, size) in enumerate(ACPI_PORTS)]
    grants += [f'@acpi-region{i}=region/{address:#x}/{size:#x}' for i, (address, size) in enumerate(ACPI_REGIONS)]
    return lines + ['native acpid ' + ' '.join(grants), 'require acpi-ready 15000 41435031000000000100000001000000']


def machine_name(args):
    """The name the machine's DHCP requests carry: --hostname, else the platform's."""
    return getattr(args, 'hostname', None) or args.profile


def desktop_conf(args):
    """A Deck or Mac Pro desktop's init.conf: the one desktop graph (desktop/tools/desktop_graph.py) with this machine's
    devices, from desktop/oscar/platforms/{deck,indite}.toml."""
    wifi = getattr(args, 'wifi_credentials', None) is not None
    values = {'hostname': machine_name(args), 'gpu_grants': native_gpu_grants(args), 'webb3': getattr(args, 'webb3', WEBB3_SERVER)}
    features = {'gpu', 'gpu-session', 'vulkan-driver'}
    browser_url = getattr(args, 'browser_url', None)
    start = getattr(args, 'start', 'terminal')
    if browser_url:
        values['browser_url'] = browser_url
        features |= {'browser-url'} | ({'browser-start'} if 'browser' in start.split(',') else set())
    if args.profile == 'deck':
        sd = getattr(args, 'sd_data', False)
        values.update(acpi=acpi_lines(), display_core=' --display-core' if args.display_core else '',
                      usb_ethernet='' if wifi else '@ethernet=ethernet ', source_sha=args.source_sha,
                      sd_module_sha=getattr(args, 'sd_module_sha', ''), sd_module_bytes=getattr(args, 'sd_module_bytes', ''))
        features |= {'sd-data' if sd else 'usb-data'} | ({'wifi'} if wifi else set())
    else:
        trashcan = mac_trashcan_enabled(args)
        values.update(gpu0_clients='@gpu0-trash=client' if trashcan else '', gpu1_clients='@gpu1-trash=client' if trashcan else '',
                      trashcan=trashcan_line(' '.join(f'{k}={v}' for k, v in GRAPHICS.items()) + ' GPUD_CHANNEL=bootstrap',
                                             '@gpu0-trash=gpu @gpu1-trash=gpu') if trashcan else '')
        features |= {'trashcan'} if trashcan else set()
    launcher = ' '.join(word for word in [f'%webb3-at={args.webb3_at}' if getattr(args, 'webb3_at', None) else '',
                                          f'%proxy={args.proxy}' if getattr(args, 'proxy', None) else '',
                                          browser_input.launcher_words()] if word)
    conf = desktop_graph.init_conf(args.profile, source_sha=args.source_sha, start=start,
                                   features=features, values=values, launcher_extra=launcher,
                                   grant_prefix='@/usr/share/dross/apps/', packs=True,
                                   toolkit=app_catalog.TOOLKIT in getattr(args, 'programs', {}))
    return conf.splitlines()


def deck_conf(args):
    """The Deck image's init.conf lines for these arguments (no build products needed)."""
    graphics = dict(LD_LIBRARY_PATH='/usr/lib:/lib', LD_PRELOAD='/usr/lib/libgpud_drm.so',
        VK_DRIVER_FILES='/usr/share/vulkan/icd.d/radeon_icd.x86_64.json')
    # The checks below don't read their bootstrap messages: libgpud_drm.so takes its channel from it.
    environment = ' '.join(f'{k}={v}' for k, v in graphics.items()) + ' GPUD_CHANNEL=bootstrap'
    values = ' '.join(f'%{k}={v}' for k, v in graphics.items())
    geometry = ('%width=$display-width %height=$display-height %stride=$display-stride '
                '%format=$display-format %offset=0 %rotation=90 %gpu-bus=4')
    gpu_channels, gpud_clients = gpu_clients(['gpu-vkcheck', 'gpu-vkshare', 'gpu-raycheck']
        + (['gpu-scanoutcheck', 'gpu-session'] if args.s3_cycles else
           ['gpu-scanoutcheck', 'gpu-windowpowercheck', 'gpu-sessioncheck', 'gpu-quake-session', 'gpu-quake-launcher']
           if args.check else ['gpu-session', 'gpu-launcher']))
    conf = ['check-timeout 45000', 'channel acpi-ready', *gpu_channels]
    acpi_args = ['@acpi=firmware', '@acpi-ready=ready', '%stage=initialize', '%cpu=0', '%ecam=$ecam']
    for i, (address, size) in enumerate(ACPI_PORTS):
        conf.append(f'ioport acpi-port{i} {address:#x} {size:#x}')
        acpi_args.append(f'@acpi-port{i}=ports/{address:#x}/{size:#x}')
    for i, (address, size) in enumerate(ACPI_REGIONS):
        conf.append(f'physical acpi-region{i} {address:#x} {size:#x}')
        acpi_args.append(f'@acpi-region{i}=region/{address:#x}/{size:#x}')
    if args.s3_cycles:
        conf[1:1] = ['channel pcid-power']
        conf += ['channel acpi-power', 'ioport acpi-rtc 0x70 0x2',
                 f'physical nvs-cpnv {NVS_CPNV:#x} 0x1000', f'physical nvs-cpm {NVS_CPM:#x} 0x1000']
        acpi_args += ['@acpi-power=control', '@acpi-rtc=ports/0x70/0x2', '%wake-vector=$pm-wake-vector',
                      '%rtc-nmi-mask=0', f'@+nvs-cpm=region-ro/{NVS_CPM:#x}/0x1000/{NVS_CPM + 0x38:#x}/0x93']
    conf += ['native acpid ' + ' '.join(acpi_args),
             'require acpi-ready 15000 41435031000000000100000001000000']
    conf += [
        'physical watchdog 0xfed80000 4096',
        'physical touch-i2c 0xfedc3000 4096', 'physical touch-gpio 0xfed81000 4096',
        'ioport i8042 0x60 5',
        'physical ec-mmio 0xfe700000 4096',
        'channel seat 3', 'channel terminal',
        'channel scanout', 'channel ethernet', 'channel netready', 'netservice network',
        *network_driver_lines(args),
        'native usbd @seat=seat %controller=0x0404 %width=1280 %height=800',
        'native deck-power @i8042=i8042 @ec-mmio=ec-mmio',
        f'native unix-netd @ethernet=ethernet @network=service @netready=ready ' + ('' if args.check else '@netadmin=services ')
            + f'%dhcp=1 %hostname={machine_name(args)}',
        'wait netready 15000',
        'native deck-input @touch-i2c=i2c @touch-gpio=gpio @seat=seat',
        f'start busybox env /usr/sbin/dropbear -F -s -r /etc/dropbear/hostkey -p 22',
        *(['native deck-watchdog @watchdog=resource/physical %seconds=390'] if args.check else []),
        f'native gpud @scanout=display {gpud_clients} {native_gpu_grants(args)} serve --discovery /discovery.bin'
            + (' --display-core' if args.display_core else '')
            + ' 0000:04:00.0',
        'sleep 1500',
        f'check busybox 0 @gpu-vkcheck=gpu env {environment} /usr/bin/oscar-vkcheck --bus 4',
        f'check busybox 0 @gpu-vkshare=gpu env {environment} /usr/bin/oscar-vkshare --bus 4',
        f'check busybox 0 @gpu-raycheck=gpu env {environment} /usr/bin/oscar-raycheck --bus 4',
    ]
    if args.s3_cycles:
        s3_lines(conf, args, geometry, values)
    elif args.check:
        for fixture in ['oscar-scanoutcheck', 'oscar-windowpowercheck']:
            conf.append(f'check {fixture} 0 @display=display @+scanout=scanout @gpu-{fixture[6:]}=gpu '
                        f'@module/oscar-windowd-gpu=windowd-gpu {geometry} {values}')
        # The session check leaves the seat to the Quake check's session.
        conf += [session_check_line(geometry, values, retain_seat=True), *quake_check_lines(geometry, values)]
        conf += ['reboot', f'sleep {check_observation_ms(args)}']
    else:
        raise ValueError("a desktop image's init.conf is desktop_conf's")
    return conf


def power_off_ending(args, conf):
    """With --power-off, a run's `reboot` verdict line becomes `poweroff`: the same observation sleep follows, then init's
    end powers the machine off (no powerd here: the kernel's ACPI S5)."""
    if not getattr(args, 'power_off', False):
        return conf
    if 'reboot' not in conf:
        sys.exit('--power-off needs an image that ends its run (--check)')
    return ['poweroff' if line == 'reboot' else line for line in conf]


def quake_files(args, binaries):
    """What Quake's timedemo needs beside the session (quake_timedemo_lines): native Quake, the launcher and its list,
    and its files in RAM with what serves them."""
    native = ROOT / 'desktop/target/x86_64-unknown-none/release'
    return {'oscar-quake': (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release/oscar-quake').read_bytes(),
            'oscar-launcher': (native / 'oscar-launcher').read_bytes(),
            'apps.conf': app_catalog.apps_conf(args.profile),
            'fsd': (binaries / 'fsd').read_bytes(), 'serviced': (binaries / 'serviced').read_bytes(),
            'ram-assets': (OUT / 'ram-assets-cargo/x86_64-unknown-none/release/ram-assets').read_bytes(),
            'quake-files': quake_timedemo_files(args.quake_data, OUT / 'quake-timedemo-files.ext4')}


def stage(args, mesa, target):
    binaries = target / 'x86_64-unknown-none/release'
    desktop = ROOT / 'desktop'
    unix = ROOT / 'unix/target'
    gpu = desktop / 'target/gpu-musl/bin'
    busybox = unix / 'src/busybox-1.37.0'
    files = {name: (binaries / name).read_bytes() for name in ['init', 'pcid', 'usbd', 'deck-watchdog', 'deck-input', 'deck-power', 'acpid', 'unixd']}
    if args.s3_cycles:
        files.update({name: (binaries / name).read_bytes() for name in ['powerd', 'deck-park', 'acpi-nvscheck']})
    # The desktop's powerd: the power button's dialog and the session's end (deck.toml).
    if is_desktop(args):
        files['powerd'] = (binaries / 'powerd').read_bytes()
    if args.data:
        files['fsd'] = (binaries / 'fsd').read_bytes()
    if getattr(args, 'sd_data', False):
        files['sdhcid'] = (OUT / 'sd-cargo/x86_64-unknown-none/release/sdhcid').read_bytes()
        args.sd_module_bytes = len(files['sdhcid'])
        args.sd_module_sha = hashlib.sha256(files['sdhcid']).hexdigest()
    if not args.check:
        files['serviced'] = (binaries / 'serviced').read_bytes()
        files['apps.conf'] = app_catalog.apps_conf(args.profile)
    files['dross.elf'] = (binaries / 'dross').read_bytes()
    files['gpud'] = (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release/gpud').read_bytes()
    files['unix-netd'] = (unix / 'native/x86_64-unknown-none/release/unix-netd').read_bytes()
    files['unix-terminal-bridge'] = (unix / 'native/x86_64-unknown-linux-musl/release/unix-terminal-bridge').read_bytes()
    for name in ['oscar-session', 'oscar-terminal']:
        files[name] = (desktop / 'target/x86_64-unknown-none/release' / name).read_bytes()
    for name in ['oscar-windowd-gpu', 'oscar-scanoutcheck']:
        files[name] = (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release' / name).read_bytes() if name == 'oscar-windowd-gpu' else (gpu / name).read_bytes()
    for name in FONTS:
        files[name] = (desktop / 'fonts' / name).read_bytes()
    if args.check:
        files['oscar-windowpowercheck'] = (gpu / 'oscar-windowpowercheck').read_bytes()
        files['oscar-sessioncheck'] = (desktop / 'target/x86_64-unknown-none/release/oscar-sessioncheck').read_bytes()
    if quake_check(args):
        files.update(quake_files(args, binaries))
    else:
        for name in ['oscar-launcher', 'oscar-windowd', 'oscar-keyboard']:
            files[name] = (desktop / 'target/x86_64-unknown-none/release' / name).read_bytes()
        # The catalog's programs; a desktop image's, and its own above, linked against its toolkit (main).
        files.update(args.programs)
    files['busybox'] = (busybox / 'busybox').read_bytes()
    wifi = getattr(args, 'wifi_credentials', None) is not None
    if wifi:
        files['deck-wifi'] = (OUT / 'wifi-cargo/x86_64-unknown-none/release/deck-wifi').read_bytes()
        files['rtw8822c_fw.bin'] = (args.firmware / 'rtw8822c_fw.bin').read_bytes()
        files['wifi.credentials'] = args.wifi_credentials.read_bytes()
    files['rootfs.tar'] = runtime_root(args, mesa)
    conf = power_off_ending(args, desktop_conf(args) if is_desktop(args) else grant_vulkan_driver(deck_conf(args)))
    files['vulkan-radv'] = (ROOT / 'toolchain/target/modules/x86_64/vulkan-radv').read_bytes()
    files.update({'init.conf': ('\n'.join(conf) + '\n').encode(), 'entropy.seed': os.urandom(32),
                  'watchdog.seconds': b'120\n'})
    files.update(boot_modules(args))
    if is_desktop(args):
        # The launcher's programs as one pack (desktop_graph.launcher_packs), in place of a module each.
        files[desktop_graph.BOOT_DISPLAY] = desktop_graph.boot_display(args.profile)
        files = desktop_graph.launcher_packs(args.profile, files)
    (OUT / 'init.conf').write_bytes(files['init.conf'])
    check_init_conf(files['init.conf'])
    shutil.copy2(ROOT / 'target/deck-mesa/manifest.json', OUT / 'mesa-manifest.json')
    package(files, target, OUT, private_names=('wifi.credentials',) if wifi else ())


def stage_mac(args, mesa, target):
    """A standalone immutable runtime plus explicitly prepared writable /disk. With --check: the GPU checks on both
    D700s instead of the desktop, then a reboot; with --data too, trashcan from /disk answering one request."""
    binaries = target / 'x86_64-unknown-none/release'
    bench = getattr(args, 'bench', False)
    desktop = ROOT / 'desktop'
    unix = ROOT / 'unix/target'
    gpu = desktop / 'target/gpu-musl/bin'
    native = desktop / 'target/x86_64-unknown-none/release'
    files = {name: (binaries / name).read_bytes() for name in ['init', 'pcid', 'usbd', 'fsd', 'unixd', 'serviced']}
    # The desktop's session end and restart, and the firmware's ACPI namespace (desktop/oscar/platforms/indite.toml).
    if is_desktop(args):
        files['powerd'] = (binaries / 'powerd').read_bytes()
        files['acpid'] = (binaries / 'acpid').read_bytes()
    files.update({'dross.elf': (binaries / 'dross').read_bytes(),
                  'gpud': (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release/gpud').read_bytes(),
                  'ethd': (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release/ethd').read_bytes(),
                  'unix-netd': (unix / 'native/x86_64-unknown-none/release/unix-netd').read_bytes(),
                  'unix-terminal-bridge': (unix / 'native/x86_64-unknown-linux-musl/release/unix-terminal-bridge').read_bytes(),
                  'oscar-windowd-gpu': (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release/oscar-windowd-gpu').read_bytes(),
                  'busybox': (unix / 'src/busybox-1.37.0/busybox').read_bytes(),
                  'rootfs.tar': runtime_root(args, mesa)})
    if bench:
        files['selftest-bench'] = (binaries / 'selftest').read_bytes()
        files.update(quake_files(args, binaries))
        files['oscar-session'] = (native / 'oscar-session').read_bytes()
        for name in FONTS:
            files[name] = (desktop / 'fonts' / name).read_bytes()
    elif args.check:
        for name in ['oscar-scanoutcheck', 'oscar-windowpowercheck']:
            files[name] = (gpu / name).read_bytes()
        for name in ['oscar-session', 'oscar-terminal', 'oscar-sessioncheck']:
            files[name] = (native / name).read_bytes()
        for name in FONTS:
            files[name] = (desktop / 'fonts' / name).read_bytes()
    else:
        for name in ['oscar-session', 'oscar-launcher', 'oscar-windowd']:
            files[name] = (native / name).read_bytes()
        # The catalog's programs; a desktop image's, and its own above, linked against its toolkit (main).
        files.update(args.programs)
        files['apps.conf'] = app_catalog.apps_conf(args.profile)
    graphics = dict(LD_LIBRARY_PATH='/usr/lib:/lib', LD_PRELOAD='/usr/lib/libgpud_drm.so',
                    VK_DRIVER_FILES='/usr/share/vulkan/icd.d/radeon_icd.x86_64.json')
    values = ' '.join(f'%{key}={value}' for key, value in graphics.items())
    # Programs that don't read their bootstrap messages: libgpud_drm.so takes its channels from it.
    environment = ' '.join(f'{k}={v}' for k, v in graphics.items()) + ' GPUD_CHANNEL=bootstrap'
    geometry = ('%width=$display-width %height=$display-height %stride=$display-stride '
                '%format=$display-format %offset=0 %gpu-bus=6')
    trashcan = mac_trashcan_enabled(args)
    gpu0 = ['gpu0-sensors'] if bench else ['gpu0-vkcheck'] if args.check else []
    # No ray check: RADV offers no ray tracing on Tahiti (results/gpud-channels-1917/indite-full/run-1).
    gpu1 = (['gpu1-sensors', 'gpu1-session', 'gpu1-launcher'] if bench else
            ['gpu1-vkcheck', 'gpu1-nvkcheck', 'gpu1-vkshare', 'gpu-scanoutcheck', 'gpu-windowpowercheck',
             'gpu-sessioncheck']
            if args.check else ['gpu1-session', 'gpu1-launcher'])
    if trashcan:
        gpu0.append('gpu0-trash')
        gpu1.append('gpu1-trash')
    channels0, clients0 = gpu_clients(gpu0)
    channels1, clients1 = gpu_clients(gpu1)
    data = args.data or not args.check
    conf = ['check-timeout 240000' if args.check else 'check-timeout 600000', *(['mount data /disk'] if data else []),
            'channel disk', 'channel fsready', 'channel seat', 'channel scanout', 'channel launch',
            'channel ethernet', 'channel netready', 'channel netadmin', 'channel fsadmin', 'channel services',
            'channel tray', 'channel trayview', *(['channel benchfiles'] if bench else []),
            *channels0, *channels1,
            'broker @netadmin=admin/net @fsadmin=admin/files @services=view/desktop '
                '%rules/desktop=files:files,source:files,net/connect:network '
                '@trayview=view/tray %rules/tray=files:files,net/connect:network',
            'netservice network',
            'service ethd serve 0000:0c:00.0 @ethernet=ethernet',
            'service usbd @seat=seat @disk=block %width=$display-width %height=$display-height',
            *(['native fsd @disk=block @data=service @fsready=ready @fsadmin=services '
                '%files-root=/home %source-root=/src %writable=1 %epoch=$boot-epoch'] if data else []),
            f'native unix-netd @ethernet=ethernet @network=service @netadmin=services @netready=ready '
                f'%dhcp=1 %hostname={machine_name(args)}',
            *(['require fsready 60000 7265616479'] if data else []), 'wait netready 15000',
            'check busybox 0 cat /etc/dross-build.json']
    ssh = f'start busybox env /usr/sbin/dropbear -F -s -r /etc/dropbear/hostkey -p 22'
    gpuds = [f'native gpud serve 0000:02:00.0 {clients0} {native_gpu_grants(args)}',
             f'native gpud serve 0000:06:00.0 @scanout=display {clients1} {native_gpu_grants(args)}']
    if bench:
        conf += bench_lines(environment, geometry, values, gpuds, ssh)
    else:
        conf += [ssh, *gpuds]
    if trashcan:
        conf.append(trashcan_line(environment, '@gpu0-trash=gpu @gpu1-trash=gpu'))
    if args.check and not bench:
        conf += [f'check busybox 0 @gpu1-vkcheck=gpu env {environment} /usr/bin/oscar-vkcheck --bus 6',
                 f'check busybox 0 @gpu0-vkcheck=gpu env {environment} /usr/bin/oscar-vkcheck --bus 2',
                 f'check busybox 0 @gpu1-vkshare=gpu env {environment} /usr/bin/oscar-vkshare --bus 6',
                 # The same checks as a native program, on the RADV driver module.
                 'native-check oscar-vkcheck-native 0 @gpu1-nvkcheck=gpu']
        for fixture in ['oscar-scanoutcheck', 'oscar-windowpowercheck']:
            conf.append(f'check {fixture} 0 @display=display @+scanout=scanout @gpu-{fixture[6:]}=gpu '
                        f'@module/oscar-windowd-gpu=windowd-gpu {geometry} {values}')
        conf.append(session_check_line(geometry, values))
        if trashcan:
            # Loading the model from the disk takes a while; then one answer from the Responses API.
            conf.append('check busybox 0 sh /usr/share/dross/trashcan-check.sh')
        # `reboot` first: init reports the checks' verdict there, and reboots after the window.
        conf += ['reboot', f'sleep {check_observation_ms(args)}']
    conf = power_off_ending(args, desktop_conf(args) if is_desktop(args) else grant_vulkan_driver(conf))
    files['vulkan-radv'] = (ROOT / 'toolchain/target/modules/x86_64/vulkan-radv').read_bytes()
    if args.check and not bench:
        files['oscar-vkcheck-native'] = (ROOT / 'toolchain/target/build/x86_64-unknown-dross/release/oscar-vkcheck').read_bytes()
    files.update({'init.conf': ('\n'.join(conf) + '\n').encode()})
    if args.check:
        files['entropy.seed'] = os.urandom(32)
    files.update(boot_modules(args))
    if is_desktop(args):
        # The launcher's programs as one pack (desktop_graph.launcher_packs), in place of a module each.
        files[desktop_graph.BOOT_DISPLAY] = desktop_graph.boot_display(args.profile)
        files = desktop_graph.launcher_packs(args.profile, files)
    (OUT / 'init.conf').write_bytes(files['init.conf'])
    check_init_conf(files['init.conf'])
    shutil.copy2(ROOT / 'target/deck-mesa/manifest.json', OUT / 'mesa-manifest.json')
    package(files, target, OUT)


def mac_firmware(directory):
    return [directory / 'amdgpu' / f'tahiti_{name}.bin' for name in ['ce', 'mc', 'me', 'pfp', 'rlc', 'smc']] + [directory / 'radeon' / f'TAHITI_{name}.bin' for name in ['ce', 'mc', 'mc2', 'me', 'pfp', 'rlc', 'smc']]


def runtime_root(args, mesa):
    unix = ROOT / 'unix/target'
    busybox = unix / 'src/busybox-1.37.0'
    gpu = ROOT / 'desktop/target/gpu-musl/bin'
    rootfs = io.BytesIO()
    with tarfile.open(fileobj=rootfs, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        def data(name, content, mode=0o644):
            info = tarfile.TarInfo(name)
            info.size, info.mode = len(content), mode
            tar.addfile(info, io.BytesIO(content))
        for name in ['lib', 'usr']:
            tar.add(mesa / name, arcname=name)
        firmware = [(args.firmware / f'vangogh_{name}.bin', f'lib/firmware/amdgpu/vangogh_{name}.bin') for name in FW_NAMES] if args.profile == 'deck' else [(path, 'lib/firmware/' + str(path.relative_to(args.firmware))) for path in mac_firmware(args.firmware)]
        firmware_manifest = {'files': []}
        for path, guest_name in firmware:
            # Distribution firmware names can be links to another chip's file.
            # Materialize only these requested bytes; Mesa's own links stay intact.
            content = path.read_bytes()
            data(guest_name, content)
            firmware_manifest['files'].append({'path': guest_name, 'source': str(path),
                'resolved_source': str(path.resolve()), 'bytes': len(content), 'sha256': hashlib.sha256(content).hexdigest()})
        for name in ['graphics-manifest.json', 'psp-manifest.json']:
            path = args.firmware / name
            if path.is_file():
                firmware_manifest[name] = json.loads(path.read_text())
        notice = Path('/usr/share/doc/firmware-amd-graphics/copyright')
        if args.profile == 'indite' and notice.is_file() and all(path.resolve().is_relative_to('/usr/lib/firmware') for path, _ in firmware):
            text = notice.read_text()
            firmware_manifest['upstream_url'] = next((line.removeprefix('Source: ') for line in text.splitlines() if line.startswith('Source: ')), None)
            firmware_manifest['source_notice_sha256'] = hashlib.sha256(notice.read_bytes()).hexdigest()
            if shutil.which('dpkg-query'):
                record = subprocess.run(['dpkg-query', '-W', '-f=${Package} ${Version} ${source:Package} ${source:Version}', 'firmware-amd-graphics'], capture_output=True, text=True)
                if record.returncode == 0:
                    firmware_manifest['distribution_package'] = record.stdout.strip()
        encoded = (json.dumps(firmware_manifest, indent=2) + '\n').encode()
        data('etc/dross-firmware.json', encoded)
        (OUT / 'firmware-manifest.json').write_bytes(encoded)
        if args.profile == 'deck':
            tar.add(ROOT.parent / 'driver/platform/tests/data/steamdeck-lcd-discovery.bin', arcname='discovery.bin')
        for name in ['oscar-vkcheck', 'oscar-vkshare', 'oscar-raycheck', 'oscar-dpmcheck']:
            tar.add(gpu / name, arcname=f'usr/bin/{name}')
        tar.add(OUT / 'client/libgpud_drm.so', arcname='usr/lib/libgpud_drm.so')
        tar.add(OUT / 'client/drminfo', arcname='usr/bin/drminfo')
        tar.add(OUT / 'logdump', arcname='usr/bin/logdump')
        tar.add(unix / 'src/dropbear-2026.94/dropbear', arcname='usr/sbin/dropbear')
        tar.add(busybox / 'busybox', arcname='bin/busybox')
        data('etc/dropbear/hostkey', args.host_key.read_bytes(), 0o600)
        data('root/.ssh/authorized_keys', args.authorized_key.read_bytes(), 0o600)
        data('etc/passwd', b'root:x:0:0:root:/root:/bin/sh\n')
        data('etc/group', b'root:x:0:\n')
        # Linux programs' name servers, the DHCP lease's (desktop_graph.RESOLV_CONF).
        info = tarfile.TarInfo(desktop_graph.RESOLV_CONF[0])
        info.type, info.linkname, info.mode = tarfile.SYMTYPE, desktop_graph.RESOLV_CONF[1], 0o777
        tar.addfile(info)
        # The catalog's command-line tools (curl, iperf3, ping...) in a desktop's root, in place of BusyBox's applets.
        tools = app_catalog.tool_root(args.profile) if not args.check else ({}, {})
        app_catalog.add_tools(tar, args.profile, tools)
        for name in (busybox / 'busybox.links').read_text().splitlines():
            if name.lstrip('/') in tools[0] or name.lstrip('/') in tools[1]:
                continue
            info = tarfile.TarInfo(name.lstrip('/'))
            info.type, info.linkname, info.mode = tarfile.SYMTYPE, '/bin/busybox', 0o777
            tar.addfile(info)
        if quake_check(args):
            data(QUAKE_CHECK_SCRIPT, QUAKE_CHECK.encode(), 0o755)
        if args.check and args.data and args.profile == 'indite':
            data('usr/share/dross/trashcan-check.sh', TRASHCAN_CHECK.encode(), 0o755)
        if getattr(args, 'bench', False):
            data(f'{BENCH_DIR}/fork-exec.sh', BENCH_FORK_EXEC.encode(), 0o755)
            data(f'{BENCH_DIR}/pipe.sh', BENCH_PIPE.encode(), 0o755)
            data(f'{BENCH_DIR}/parallel.sh', BENCH_PARALLEL.encode(), 0o755)
            data(f'{BENCH_DIR}/quake-done.sh', BENCH_QUAKE_DONE.encode(), 0o755)
        if args.check:
            # The source a check image reports, which the hardware runner requires (stability/deck_run.py).
            data('etc/dross-build.json', (json.dumps({'source_sha': args.source_sha, 'profile': args.profile, 'check': True}) + '\n').encode())
        if not args.check:
            package_apps.add_root_assets(tar, packed_fonts=is_desktop(args), platform=args.profile)
            record = json.loads((OUT / 'apps-manifest.json').read_text())
            if args.pi is not None:
                record['pi_runtime'] = args.pi.record
            data('etc/dross-build.json', (json.dumps(record, indent=2) + '\n').encode())
            for name in ['tailscale', 'tailscaled']:
                data('usr/bin/' + name, (OUT / 'tailnet' / name).read_bytes(), 0o755)
            # Available after the user's enrollment choice. State belongs on the writable data disk.
            tailnet = (ROOT / 'desktop/oscar/tailscale.sh').read_text().replace('/oscar/bin/', '/usr/bin/')
            if not is_desktop(args):
                tailnet = tailnet.replace('/var/lib/tailscale', '/disk/var/lib/tailscale')
            data('etc/tailscale.sh', tailnet.encode(), 0o755)
        if is_desktop(args):
            # The one desktop graph's root: the programs folder at /oscar and what this machine is, for tools/ship.py;
            # Tailscale's state on the disk; the shell's `open`; logd.
            for name, target in [('oscar', '/disk' + desktop_graph.PROGRAMS_ROOT), ('var/lib/tailscale', '/disk/.tailscale')]:
                info = tarfile.TarInfo(name)
                info.type, info.linkname, info.mode = tarfile.SYMTYPE, target, 0o777
                tar.addfile(info)
            data('etc/dross-platform', desktop_graph.record(args.profile))
            data('usr/bin/open', (ROOT / 'desktop/oscar/open.sh').read_bytes(), 0o755)
            data('etc/booted-ok.sh', (ROOT / 'desktop/oscar/booted-ok.sh').read_bytes(), 0o755)
            data('usr/bin/close', (ROOT / 'desktop/oscar/close.sh').read_bytes(), 0o755)
            for name, path in desktop_graph.unix_tools('x86_64', OUT).items():
                data(name, path.read_bytes(), 0o755)
        if getattr(args, 'six', False):
            names = []
            for name in TOOL_TARS:
                with tarfile.open(ROOT / 'target/selfhost' / name) as tools:
                    names += tools.getnames()
            x86_tools.configure_root(tar, tool_links(names, set(tar.getnames())), SOURCE_PATH)
            data('etc/ld-musl-x86_64.path', tool_library_path())
        if getattr(args, 'pi', None) is not None:
            args.pi.add_root(tar)
    return rootfs.getvalue()


if __name__ == '__main__':
    main()
