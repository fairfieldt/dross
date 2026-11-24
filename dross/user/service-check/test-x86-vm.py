#!/usr/bin/env python3
"""x86 drivers as init `service` lines, restarted under load in x86_64 QEMU with an IOMMU (DRIVER-RESTART.md;
the unified architecture's Phase 2, step 1). Run under KVM (voyage), never TCG on the Mac.

Each case boots one driver as a `service` line with a client using it, then from a root shell runs
`initctl restart DRIVER` (a stop request: the driver quiesces and exits) and `initctl kill DRIVER` (a crash: no
stop request). Both times init must have pcid release the run's PCI functions (RELEASE_ALL: bus mastering and
MSI off and read back, the IOMMU domain freed) before the next run takes the device.

- release: synthetic pcid tests a complete release, handoff, partial quarantine, refused release, stale reply
           with no receipt, and a closed receipt channel. No PCI devices or writable disks are passed through.
- irq:   i8042 edges, level SCI acknowledgement, and cross-CPU turnover with the SCI asserted.
- pci-irq: e1000e MSI replacement, direct disable, and indexed MSI-X custody through the pcid client.
- nic:   unix-nic (e1000) under netd. One HTTP download runs across both restarts and must arrive intact; a new
         connection works after them.
- nvme:  nvmed serving fsd's root disk, under a writer appending and syncing (the kill only with --crash-disks,
         which needs fsd's recovery). After each restart a 3 MiB file is
         copied and checked; the next boot reads it back and the host's e2fsck finds the disk clean.
- usb:   usbd (xHCI) serving fsd a USB stick, the same checks as nvme, with a keyboard on the bus.
- acpi:  acpid (the firmware's ACPI namespace, loaded) restarted and killed; each run loads it again.
- sd:    sdhcid's block service (sdhci-qemu-server, QEMU's SDHCI and an SD card) serving fsd, the same checks as nvme:
         the Deck's SD data line as a service.
- audio: audiod (HDA) with a client that keeps playing 0.1 s blocks on one init-wired channel; it must be
         playing again after both, and to the end.

--iommu intel (VT-d) or amd (AMD-Vi), interrupt remapping on. Build first, from dross/:
  python3 unix/build.py                  (the Unix root with initctl and BusyBox; unix-nic, unix-netd)
  cargo build --release --target x86_64-unknown-none -p fsd -p nvmed -p audiod -p acpid --features nvmed/native,audiod/native \\
      --bin fsd --bin nvmed --bin audiod --bin audio-restart-client --bin acpid
  DROSS_BUILD_SHA=service-check cargo build --release --manifest-path user/sdhcid/Cargo.toml --features native \\
      --target x86_64-unknown-none --bin sdhci-qemu-server
  cargo build --release --target x86_64-unknown-none -p service-check \\
      --bin pci-restart-fixture --bin irq-check --bin pci-irq-check
The kernel, init, pcid, usbd and unixd are built by stage-image.py. Logs go to --work.
"""
import argparse
import json
import hashlib
import http.server
import io
import os
from pathlib import Path
import shutil
import socket
import socketserver
import subprocess
import sys
import tarfile
import threading
import time

DROSS = Path(__file__).resolve().parents[2]
NATIVE = DROSS / 'target/x86_64-unknown-none/release'
UNIX = DROSS / 'unix/target'
UNIX_NATIVE = UNIX / 'native/x86_64-unknown-none/release'
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else None
E2FSCK = shutil.which('e2fsck') or '/sbin/e2fsck'

PREAMBLE = 'check-timeout 300000\n'
CRASH_DISKS = False
NIC_BYTES = 48 << 20
# The download runs at about 3 MiB/s, so it spans both restarts.
NIC_RATE = 3 << 20


def run(*command, **kwargs):
    subprocess.run([str(c) for c in command], check=True, **kwargs)


def firmware():
    for directory in ['/usr/share/OVMF', '/usr/share/qemu', '/usr/local/share/qemu', '/opt/homebrew/share/qemu']:
        for code, variables in [('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),
                                ('edk2-x86_64-code.fd', 'edk2-i386-vars.fd')]:
            if (Path(directory) / code).exists() and (Path(directory) / variables).exists():
                return Path(directory) / code, Path(directory) / variables
    raise SystemExit('OVMF not found')


def host_address():
    """This host's tailnet address, which the guest reaches through QEMU's NAT."""
    if shutil.which('tailscale'):
        return subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10).strip().splitlines()[0]
    return '127.0.0.1'


class Download(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


def download_server(payload):
    """Serves /big (payload, at NIC_RATE) and /small over HTTP."""
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            body = payload if self.path == '/big' else b'small\n'
            self.send_response(200)
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            chunk = NIC_RATE // 20
            try:
                for at in range(0, len(body), chunk):
                    self.wfile.write(body[at:at + chunk])
                    if self.path == '/big':
                        time.sleep(0.05)
            except (BrokenPipeError, ConnectionResetError):
                pass

    server = Download((host_address(), 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def rootfs(work, files):
    """The Unix root (BusyBox, initctl) with `files` ({path: bytes}) added."""
    out = work / 'rootfs.tar'
    shutil.copyfile(UNIX / 'esp/modules/rootfs.tar', out)
    with tarfile.open(out, 'a', format=tarfile.USTAR_FORMAT) as tar:
        for path, data in files.items():
            info = tarfile.TarInfo(path)
            info.size, info.mode = len(data), 0o755
            tar.addfile(info, io.BytesIO(data))
    return out


class Machine:
    def __init__(self, work, conf, devices, iommu, modules, files=None, usb=False, i8042=False):
        self.work = work
        work.mkdir(parents=True, exist_ok=True)
        (work / 'init.conf').write_text(PREAMBLE + conf)
        stage = work / 'stage'
        root = rootfs(work, files or {})
        run(sys.executable, DROSS / 'stage-image.py', '--out', stage, '--init-conf', work / 'init.conf', '--rootfs', root,
            '--features', 'unix', *[f'--module={n}={p}' for n, p in modules.items()],
            # Without an xHCI, init's own usbd would find none and fail the checks. The kernel's selftests are
            # stability/'s, not this test's.
            *([] if usb else ['--omit-module', 'usbd']), '--omit-module', 'selftest', cwd=DROSS,
            stdout=subprocess.DEVNULL)
        esp = stage / 'esp'
        shutil.rmtree(esp, ignore_errors=True)
        (esp / 'EFI/BOOT').mkdir(parents=True)
        shutil.copy2(stage / 'BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
        code, variables = firmware()
        shutil.copy2(variables, stage / 'vars.fd')
        self.log = work / 'qemu.log'
        self.log.write_bytes(b'')
        if iommu == 'amd':
            cpu = 'EPYC,+x2apic,-fxsr-opt,-misalignsse,-osvw,-topoext,-nrip-save,-xsavec'
            # QEMU 11 (run-qemu.sh) places the IOMMU's PCI function itself and has dma-remap; QEMU 10 (voyage) makes
            # its own function and translates emulated devices without dma-remap.
            help = subprocess.run(['qemu-system-x86_64', '-device', 'amd-iommu,help'], capture_output=True, text=True).stdout
            if 'pci-id' in help:
                unit = ['-device', 'AMDVI-PCI,id=amdvi,addr=10.0', '-device', 'amd-iommu,intremap=on,dma-remap=on,pci-id=amdvi']
            else:
                unit = ['-device', 'amd-iommu,intremap=on']
        else:
            cpu = 'IvyBridge,+x2apic'
            unit = ['-device', 'intel-iommu,intremap=on']
        accel = ['-accel', ACCEL, '-machine', 'kernel-irqchip=split'] if ACCEL else ['-accel', 'tcg']
        command = ['qemu-system-x86_64', '-machine', 'q35' if i8042 else 'q35,i8042=off', *accel, '-cpu', cpu, '-smp', '4', '-m', '2G',
                   *unit, '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
                   '-drive', f'if=pflash,format=raw,file={stage}/vars.fd', '-drive', f'format=raw,file=fat:rw:{esp}',
                   '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', *devices, '-serial', f'file:{self.log}',
                   '-display', 'none', '-monitor', f'unix:{work}/monitor.sock,server,nowait', '-no-reboot']
        (work / 'command.txt').write_text(' '.join(command) + '\n')
        if sys.platform.startswith('linux') and shutil.which('nice'):
            command = ['nice', '-n', '10'] + command
        self.qemu = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=open(work / 'qemu-stderr.log', 'wb'))

    def monitor(self, commands, seconds=.5):
        replies = []
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(2)
            client.connect(str(self.work / 'monitor.sock'))
            for command in commands:
                client.sendall(command.encode() + b'\n')
                time.sleep(seconds)
                reply = bytearray()
                client.settimeout(.3)
                try:
                    while chunk := client.recv(65536):
                        reply.extend(chunk)
                except socket.timeout:
                    pass
                replies.append({'command': command, 'output': reply.decode(errors='replace')})
        return replies

    def hang(self):
        """A guest that stopped making progress: an NMI to every CPU first (the kernel logs what each was running),
        then each CPU's registers and the interrupt state, into hang.json."""
        try:
            evidence = self.monitor(['nmi'], 3) + self.monitor(['stop', 'info cpus', 'info registers -a', 'info irq', 'info pic'])
        except OSError as error:
            evidence = [{'error': str(error)}]
        (self.work / 'hang.json').write_text(json.dumps(evidence, indent=2) + '\n')

    def text(self):
        return self.log.read_text(errors='replace')

    def finish(self, timeout):
        """Waits for the guest's own reboot (QEMU exits under -no-reboot)."""
        try:
            self.qemu.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            self.hang()
            self.qemu.kill()
            self.qemu.wait()
            raise RuntimeError(f'no reboot in {timeout} s; see {self.log} and {self.work}/hang.json')
        for failure in ['panicked at', 'panic on cpu', 'checks FAILED']:
            if failure in self.text():
                raise RuntimeError(f'guest failed ({failure}); see {self.log}')
        if 'all checks passed' not in self.text():
            raise RuntimeError(f'init did not report its checks passed; see {self.log}')

    def close(self):
        if self.qemu.poll() is None:
            self.qemu.kill()
            self.qemu.wait()


def need(text, markers, where):
    for marker in markers:
        if marker not in text:
            raise RuntimeError(f'no {marker!r}; see {where}')


def released(text, name, times):
    """pcid released the driver's functions between runs, `times` times, and quarantined none."""
    count = text.count(f'service {name}: pcid released ')
    if count < times or any(f'service {name}: {failure}' in text for failure in
                           ['pcid quarantined', 'PCI release unknown']):
        raise RuntimeError(f'{name}: pcid released {count} times, expected {times}, or kept a function quarantined')


RESTART = '''/usr/bin/initctl restart {name} && echo {tag}: restarted
{after}
/usr/bin/initctl kill {name} && echo {tag}: killed
{after_kill}
'''


def release(work, iommu):
    modes = ('released', 'handoff', 'quarantined', 'refused', 'stale', 'absent')
    conf = ''.join(f'service pci-fixture %service={mode} %mode={mode} %stop-ms=1000\n' for mode in modes)
    conf += 'check /bin/busybox 0 sh /test/release.sh\nsleep 2000\nreboot\n'
    script = """set -e
sleep 2
/usr/bin/initctl restart released
/usr/bin/initctl restart handoff
for name in quarantined refused stale absent; do
    if /usr/bin/initctl restart "$name"; then
        echo "PCI fixture: unsafe restart of $name"
        exit 1
    fi
    if /usr/bin/initctl start "$name"; then
        echo "PCI fixture: unsafe start of $name"
        exit 1
    fi
done
/usr/bin/initctl list
echo "PCI fixture: blocked starts rejected"
"""
    binary = NATIVE / 'pci-restart-fixture'
    machine = Machine(work, conf, [], iommu, {'pci-fixture': binary, 'pcid': binary},
                      {'test/release.sh': script.encode()})
    try:
        machine.finish(160)
    finally:
        machine.close()
    text = machine.text()
    need(text, [*(f'PCI fixture: {mode} run 1' for mode in modes), 'PCI fixture: released run 2',
                'PCI fixture: handoff run 2', 'service handoff: PCI ownership handed off',
                'service quarantined: pcid quarantined 1 functions', 'service refused: PCI release unknown (Busy)',
                'service stale: PCI release unknown (TimedOut)', 'service absent: PCI release unknown (PeerClosed)',
                'PCI fixture: blocked starts rejected'], machine.log)
    if any(f'service {mode}: start 2' in text for mode in modes[2:]):
        raise RuntimeError(f'unsafe start after blocked PCI release; see {machine.log}')
    released(text, 'released', 1)
    print(f'ok release ({iommu}): complete release and handoff restarted, retained and unknown releases blocked',
          flush=True)


def nic(work, iommu):
    payload = os.urandom(NIC_BYTES)
    digest = hashlib.sha256(payload).hexdigest()
    server = download_server(payload)
    address, port = server.server_address
    # netready means netd can serve requests, even while it is still discovering a link.
    script = f'''attempts=0
until wget -q -T 2 -O /dev/null http://{address}:{port}/small; do
  attempts=$((attempts + 1))
  if [ "$attempts" -ge 30 ]; then
    echo nic-test: network did not become ready
    exit 1
  fi
  sleep 1
done
echo nic-test: downloading
( wget -q -O - http://{address}:{port}/big | sha256sum > /tmp/sum; echo nic-test: download ended ) &
sleep 3
''' + RESTART.format(name='unix-nic', tag='nic-test', after='sleep 3', after_kill='') + f'''wait
test "$(cut -d' ' -f1 /tmp/sum)" = "{digest}" && echo nic-test: one download across both, intact
wget -q -O - http://{address}:{port}/small | grep -q small && echo nic-test: a new connection after them
/usr/bin/initctl list
'''
    conf = ('channel ethernet\nchannel netready\nnetservice net\n'
            'service unix-nic @ethernet=ethernet\n'
            'native unix-netd @ethernet=ethernet @net=service @netready=ready\n'
            'wait netready 60000\ncheck /bin/busybox 0 sh /test/nic.sh\nsleep 2000\nreboot\n')
    machine = Machine(work, conf, ['-netdev', 'user,id=net0', '-device', 'e1000,netdev=net0'], iommu,
                      {'unix-nic': UNIX_NATIVE / 'unix-nic', 'unix-netd': UNIX_NATIVE / 'unix-netd'},
                      {'test/nic.sh': script.encode()})
    try:
        machine.finish(240)
    finally:
        machine.close()
        server.shutdown()
    text = machine.text()
    need(text, ['nic-test: restarted', 'unix-nic: stopped (run 1)', 'service unix-nic: ended for initctl',
                'service unix-nic: start 3', 'nic-test: killed', 'nic-test: one download across both, intact',
                'nic-test: a new connection after them'], machine.log)
    released(text, 'unix-nic', 2)
    print(f'ok nic ({iommu}): one download across a restart and a crash of unix-nic, pcid released it both times',
          flush=True)


def disk(work, iommu, case):
    """nvme, usb or sd: fsd's root disk from a restarted provider, under a writer."""
    name = {'nvme': 'nvmed', 'usb': 'usbd', 'sd': 'sdhci-qemu-server'}[case]
    root = work / 'disk-root'
    (root / 'test').mkdir(parents=True)
    payload = os.urandom(3 << 20)
    digest = hashlib.sha256(payload).hexdigest()
    (root / 'test/payload').write_bytes(payload)
    (root / 'test/writer.sh').write_text('''echo disk-test: writing
while :; do
  date >> /disk/test/log 2>/dev/null; sync 2>/dev/null
  sleep 0.05
done
''')
    back = '''i=0
until touch /disk/test/probe 2>/tmp/touch.err; do
  i=$((i + 1)); [ $i -eq 1 ] && echo "disk-test: waiting for the disk: $(cat /tmp/touch.err)"
  [ $i -gt 300 ] && { echo disk-test: the disk never came back; ls -l /disk/test; exit 1; }
  sleep 0.1
done
'''
    copy = lambda n: (back + f'cp /disk/test/payload /disk/test/copy{n} && sync\n'
                      f'test "$(sha256sum /disk/test/copy{n} | cut -d\' \' -f1)" = "{digest}" && echo disk-test: copy {n} written\n')
    # A crash of the disk's provider needs fsd's recovery (resync and resend), which lands separately: until then the
    # disk cases stop at a restart unless --crash-disks.
    crash = CRASH_DISKS
    script = RESTART.format(name=name, tag='disk-test', after=copy(1), after_kill=copy(2))
    if not crash:
        script = script.split('/usr/bin/initctl kill')[0]
    (root / 'test/restart.sh').write_text('sleep 4\n' + script + '/usr/bin/initctl list\n')
    copies = (1, 2) if crash else (1,)
    (root / 'test/read.sh').write_text(''.join(
        f'test "$(sha256sum /disk/test/copy{n} | cut -d\' \' -f1)" = "{digest}" && echo disk-test: copy {n} read back\n'
        for n in copies))
    image = work / 'disk.img'
    run(sys.executable, DROSS / 'linux/mkroot.py', image, 128, root, stdout=subprocess.DEVNULL)
    if case == 'nvme':
        devices = ['-drive', f'if=none,id=disk,format=raw,file={image}', '-device', 'nvme,drive=disk,serial=dross-restart']
        provider = 'nvmed @disk=block %writable=1'
        modules = {'nvmed': NATIVE / 'nvmed'}
    elif case == 'sd':
        # The card at 00:04.0, the one function the QEMU server takes; its owner checks its own image's hash.
        # Stripped here as stage-image.py strips modules, so the owner's hash of its own image is of these bytes.
        server = work / 'sdhci-qemu-server'
        shutil.copy2(DROSS / 'user/sdhcid/target/x86_64-unknown-none/release/sdhci-qemu-server', server)
        sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
        run(next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy')), '--strip-all', server)
        program = server.read_bytes()
        devices = ['-device', 'sdhci-pci,addr=04.0', '-drive', f'if=none,id=card,format=raw,file={image}',
                   '-device', 'sd-card,drive=card']
        provider = (f'sdhci-qemu-server @disk=block @module/sdhci-qemu-server=self-image %source=service-check '
                    f'%module-sha={hashlib.sha256(program).hexdigest()} %module-bytes={len(program)} '
                    f'%blocks={image.stat().st_size // 512}')
        modules = {'sdhci-qemu-server': server}
    else:
        devices = ['-device', 'qemu-xhci,id=xhci', '-drive', f'if=none,id=stick,format=raw,file={image}',
                   '-device', 'usb-storage,bus=xhci.0,drive=stick', '-device', 'usb-kbd,bus=xhci.0']
        provider = 'usbd @disk=block'
        modules = {}
    modules['fsd'] = NATIVE / 'fsd'
    head = 'channel disk\nchannel fsready\nmount root /disk\n'
    fs = 'native fsd @disk=block @root=service @fsready=ready %writable=1\nwait fsready 60000\n'
    conf = (head + f'service {provider}\n' + fs + 'start /bin/busybox sh /disk/test/writer.sh\n'
            'check /bin/busybox 0 sh /disk/test/restart.sh\nsleep 2000\nreboot\n')
    machine = Machine(work / 'restart', conf, devices, iommu, modules, usb=case == 'usb')
    try:
        machine.finish(240)
    finally:
        machine.close()
    text = machine.text()
    stopped = {'nvme': 'nvmed: stop requested', 'usb': 'USB: stopping (run 1)', 'sd': 'stopping for init'}[case]
    # The copies themselves are checked at the next boot: the guest's last lines can miss the log.
    need(text, ['disk-test: restarted', stopped] + (['disk-test: killed', f'service {name}: ended for initctl'] if crash else []),
         machine.log)
    if 'disk-test: the disk never came back' in text:
        raise RuntimeError(f'the disk never came back; see {machine.log}')
    released(text, name, 2 if crash else 1)
    print(f'ok {case} ({iommu}): fsd wrote through a restart{" and a crash" if crash else ""} of {name}; pcid released it',
          flush=True)
    plain = head + f'native {provider}\n' + fs + 'check /bin/busybox 0 sh /disk/test/read.sh\nsleep 2000\nreboot\n'
    machine = Machine(work / 'read', plain, devices, iommu, modules, usb=case == 'usb')
    try:
        machine.finish(180)
    finally:
        machine.close()
    need(machine.text(), [f'disk-test: copy {n} read back' for n in copies], machine.log)
    result = subprocess.run([E2FSCK, '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f'{case}: e2fsck: ' + result.stdout + result.stderr)
    print(f'ok {case} ({iommu}): the copies read back at the next boot, e2fsck clean', flush=True)


def audio(work, iommu):
    script = 'sleep 5\n' + RESTART.format(name='audiod', tag='audio-test', after='sleep 8', after_kill='') + \
        '/usr/bin/initctl list\n'
    conf = ('channel audio\nservice audiod @audio=service\n'
            'native-check audio-restart-client 0 @audio=audio %seconds=40 %tail=10\n'
            'sleep 2000\nreboot\n')
    # The script starts first, in the early pass, so it runs beside the client.
    conf = 'start /bin/busybox sh /test/audio.sh\n' + conf
    machine = Machine(work, conf, ['-audiodev', 'none,id=audio', '-device', 'intel-hda,id=hda',
                                   '-device', 'hda-output,bus=hda.0,audiodev=audio'], iommu,
                      {'audiod': NATIVE / 'audiod', 'audio-restart-client': NATIVE / 'audio-restart-client'},
                      {'test/audio.sh': script.encode()})
    try:
        machine.finish(180)
    finally:
        machine.close()
    text = machine.text()
    need(text, ['audio-test: restarted', 'audiod: stopped (run 1)', 'audio-test: killed',
                'service audiod: ended for initctl', 'service audiod: start 3'], machine.log)
    after = text.split('audio-test: killed', 1)[1]
    if 'audio-client: ' not in after or ' played, ' not in text:
        raise RuntimeError(f'audio: the client did not play after the crash; see {machine.log}')
    released(text, 'audiod', 2)
    summary = [line for line in text.splitlines() if ' played, ' in line][-1]
    print(f'ok audio ({iommu}): playing again after a restart and a crash of audiod ({summary.split("audio-client: ")[1]})',
          flush=True)


def acpi(work, iommu):
    """acpid as a service, the namespace loaded (`%stage=load`): a restart and a crash, each run loading it again."""
    script = 'sleep 3\n' + RESTART.format(name='acpid', tag='acpi-test', after='sleep 3', after_kill='sleep 3') + \
        '/usr/bin/initctl list\n'
    # q35's ACPI PM block (PM1, the timer, GPE0), which uACPI sets up its events with, even before any method runs.
    conf = ('channel acpi-ready\nioport acpi-pm 0x600 0x80\n'
            'service acpid @acpi=firmware @acpi-ready=ready @acpi-pm=ports/0x600/0x80 %stage=load %machine=q35 %cpu=0 '
            '%ecam=$ecam\n'
            'require acpi-ready 15000 41435031000000000100000000000000\n'
            'check /bin/busybox 0 sh /test/acpi.sh\nsleep 2000\nreboot\n')
    machine = Machine(work, conf, [], iommu, {'acpid': NATIVE / 'acpid'}, {'test/acpi.sh': script.encode()})
    try:
        machine.finish(180)
    finally:
        machine.close()
    text = machine.text()
    need(text, ['acpi-test: restarted', 'acpi-test: killed', 'service acpid: ended for initctl',
                'service acpid: start 3'], machine.log)
    loads = text.count('acpid: S5 sleep types')
    if loads < 3:
        raise RuntimeError(f'acpi: the namespace loaded {loads} times, not 3; see {machine.log}')
    print(f'ok acpi ({iommu}): acpid loaded the namespace again after a restart and a crash', flush=True)


def wired(work, iommu):
    """I/O APIC lines: the keyboard (GSI 1, edge) and the SCI (GSI 9, level) by interrupt (irq-check.rs)."""
    conf = ('gsi kbd 1 1\ngsi kbd2 1 1\ngsi sci 9 1\nioport i8042 0x60 5\nioport pm 0x600 4\n'
            'native-check irq-check 0 @kbd=kbd @kbd2=kbd2 @sci=sci @i8042=i8042 @pm=pm %pm1a=0x600\nsleep 2000\nreboot\n')
    machine = Machine(work, conf, [], iommu, {'irq-check': NATIVE / 'irq-check'}, i8042=True)
    try:
        deadline = time.monotonic() + 120
        def until(marker):
            while marker not in machine.text():
                if machine.qemu.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError(f'no {marker!r}; see {machine.log}')
                time.sleep(.2)
        until('irq-check: keyboard bound')
        machine.monitor([f'sendkey {k}' for k in 'dross'], .2)
        until('irq-check: SCI bound')
        machine.monitor(['system_powerdown'])
        until('irq-check: SCI turnover armed')
        machine.monitor(['system_powerdown'])
        machine.finish(60)
    finally:
        machine.close()
    text = machine.text()
    need(text, ['scan codes by interrupt', 'irq-check: SCI is level',
                'asserted SCI transferred from CPU 0 to CPU 1; old pending bit drained once', 'irq-check: ok'], machine.log)
    print(f'ok irq ({iommu}): keyboard and level SCI; asserted SCI handed from CPU 0 to CPU 1', flush=True)


def pci_irq(work, iommu):
    conf = 'native-check pci-irq-check 0\nsleep 2000\nreboot\n'
    machine = Machine(work, conf, ['-nic', 'none', '-device', 'e1000e'], iommu,
                      {'pci-irq-check': NATIVE / 'pci-irq-check'})
    try:
        machine.finish(60)
    finally:
        machine.close()
    need(machine.text(), ['replaced enabled MSI; next link event reached the new route',
                          'direct disable read back off; both notifications quiet',
                          'indexed MSI-X preserved live siblings and kept previous lease entries masked',
                          'driver adapter retired indexed events and recovered plain MSI after partial setup'], machine.log)
    print(f'ok pci-irq ({iommu}): MSI replacement, indexed MSI-X custody and driver adapter recovery', flush=True)


CASES = {'release': release, 'nic': nic, 'irq': wired, 'pci-irq': pci_irq,
         'nvme': lambda w, i: disk(w, i, 'nvme'), 'usb': lambda w, i: disk(w, i, 'usb'),
         'sd': lambda w, i: disk(w, i, 'sd'), 'audio': audio, 'acpi': acpi}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('cases', nargs='*', default=list(CASES))
    parser.add_argument('--iommu', choices=['intel', 'amd'], action='append')
    parser.add_argument('--work', type=Path, required=True, help='a new directory for images and logs')
    parser.add_argument('--crash-disks', action='store_true', help="kill the disk drivers too (needs fsd's recovery)")
    args = parser.parse_args()
    global CRASH_DISKS
    CRASH_DISKS = args.crash_disks
    if not set(args.cases) <= set(CASES):
        parser.error(f'cases are {", ".join(CASES)}')
    if not ACCEL:
        print('no KVM here: this test runs under KVM on an x86_64 host', file=sys.stderr)
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    failed = []
    for iommu in args.iommu or ['intel']:
        for case in args.cases:
            try:
                CASES[case](work / f'{case}-{iommu}', iommu)
            except (RuntimeError, subprocess.CalledProcessError) as error:
                print(f'FAILED {case} ({iommu}): {error}', flush=True)
                failed.append(f'{case}-{iommu}')
    if failed:
        raise SystemExit(f'failed: {" ".join(failed)}')


if __name__ == '__main__':
    main()
