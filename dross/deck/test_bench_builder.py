#!/usr/bin/env python3
"""The Mac Pro benchmark image (--check --bench): its init.conf order, Quake's exit, the fork/exec script, its modules."""
import contextlib
import importlib.util
import io
import ipaddress
from pathlib import Path
import struct
import subprocess
import tempfile
import types
import unittest
from unittest.mock import patch
import build

spec = importlib.util.spec_from_file_location('bench_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def read_bundle(raw):
    files, at = {}, 8
    while True:
        n = struct.unpack_from('<H', raw, at)[0]; at += 2
        if not n:
            return files
        name = raw[at:at + n].decode(); at += n
        size = struct.unpack_from('<Q', raw, at)[0]; at += 8
        files[name] = raw[at:at + size]; at += size


class BenchBuilder(unittest.TestCase):
    def test_workloads_run_in_order_before_ssh_and_the_reboot(self):
        lines = desktop.bench_lines('ENV', 'GEO', 'VALUES', ['native gpud serve A', 'native gpud serve B'], 'start SSH')
        at = lambda text: next(i for i, line in enumerate(lines) if text in line)
        order = [at('start SSH'), at('%mode=bench'), at('fork-exec.sh'), at('pipe.sh'), at('parallel.sh'), at('native gpud serve A'), at('native gpud serve B'),
                 at('@gpu0-sensors=gpu'), at('@gpu1-sensors=gpu'), at('native oscar-session'), at('native oscar-launcher'), at('quake-done.sh'),
                 at('%mode=clock'), lines.index('reboot')]
        self.assertEqual(order, sorted(order))
        self.assertEqual(lines[-2:], ['reboot', 'sleep 30000'])
        self.assertIn('%start=quake', lines[at('native oscar-launcher')])
        self.assertIn('@module/oscar-quake=module/oscar-quake', lines[at('native oscar-launcher')])
        self.assertTrue(lines[at('%mode=bench')].startswith('native-check selftest-bench 0 '))
        # The samplers take turns, as their lines carry no GPU, and finish before the reboot's drain.
        sensors = [line for line in lines if 'drminfo gpud sensors' in line]
        self.assertEqual(len(sensors), 2)
        (count0, interval0), (count1, interval1) = [map(int, line.split()[-2:]) for line in sensors]
        pause = int(lines[at('@gpu0-sensors=gpu') + 1].split()[1])
        self.assertLess(count0 * interval0, pause)
        self.assertLessEqual(count1 * interval1, desktop.BENCH_QUAKE_MS)

    def test_quake_quits_well_after_the_timedemo(self):
        cfg = desktop.BENCH_QUAKE_CFG.splitlines()
        aliases = {line.split()[1]: line.split('"')[1] for line in cfg if line.startswith('alias ')}
        def frames(word):
            return 1 if word == 'wait' else sum(frames(w.strip()) for w in aliases[word].split(';'))
        body = [line for line in cfg if not line.startswith('alias ')]
        self.assertEqual(body[0], 'timedemo demo1')
        self.assertEqual(body[-1], 'quit')
        waits = sum(frames(word) for word in body[1:-1])
        # demo1 is 969 frames; a margin covers loading, and quitting late costs only seconds at the console.
        self.assertGreaterEqual(waits, 969 + 200)
        self.assertLessEqual(waits, 1500)

    def test_fork_exec_script_reports_each_repetition(self):
        with tempfile.TemporaryDirectory() as directory:
            uptime = Path(directory) / 'uptime'
            uptime.write_text('12.08 0.00\n')
            script = desktop.BENCH_FORK_EXEC.replace('/proc/uptime', str(uptime))
            out = subprocess.run(['sh', '-c', script, 'sh', '3', '2'], capture_output=True, text=True, check=True).stdout
        self.assertEqual(out.splitlines(), [f'BENCH fork-exec rep={r} n=3 centiseconds=0 us_each=0' for r in (1, 2)])

    def test_pipe_script_reports_each_repetition(self):
        with tempfile.TemporaryDirectory() as directory:
            uptime = Path(directory) / 'uptime'
            uptime.write_text('12.08 0.00\n')
            script = desktop.BENCH_PIPE.replace('/proc/uptime', str(uptime)).replace('/bin/dd', 'dd').replace('/bin/cat', 'cat')
            out = subprocess.run(['sh', '-c', script, 'sh', '1', '2'], capture_output=True, text=True, check=True).stdout
        self.assertEqual(out.splitlines(), [f'BENCH pipe rep={r} mib=1 centiseconds=0' for r in (1, 2)])

    def test_parallel_script_reports_each_count_and_repetition(self):
        with tempfile.TemporaryDirectory() as directory:
            uptime = Path(directory) / 'uptime'
            uptime.write_text('12.08 0.00\n')
            script = desktop.BENCH_PARALLEL.replace('/proc/uptime', str(uptime)).replace('/bin/busybox sh', 'sh')
            out = subprocess.run(['sh', '-c', script, 'sh', '10', '2', '1', '3'], capture_output=True, text=True, check=True).stdout
        self.assertEqual(out.splitlines(), [f'BENCH parallel rep={r} procs={p} iters=10 centiseconds=0' for p in (1, 3) for r in (1, 2)])

    def test_bench_bundle_has_its_programs_not_the_whole_selftest(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'dross'; out = root / 'target/mac-desktop'; target = out / 'cargo'
            def put(path, data=b'fixture'):
                path.parent.mkdir(parents=True, exist_ok=True); path.write_bytes(data)
            native = target / 'x86_64-unknown-none/release'
            for name in ['init', 'dross', 'pcid', 'usbd', 'unixd', 'fsd', 'serviced', 'selftest']:
                put(native / name, b'\x7fELF\x02\x01\x01' + b'\0' * 9 + struct.pack('<HH', 2, 62) + b'\0' * 64
                    if name == 'init' else name.encode())
            for name in ['oscar-session', 'oscar-launcher']:
                put(root / 'desktop/target/x86_64-unknown-none/release' / name)
            put(root / 'toolchain/target/build/x86_64-unknown-dross/release/oscar-quake', b'quake')
            put(out / 'ram-assets-cargo/x86_64-unknown-none/release/ram-assets', b'ram-assets')
            put(root / 'quake/id1/pak0.pak', b'PACK' + b'\0' * 8)
            for name in ['gpud', 'oscar-windowd-gpu']:
                put(root / 'toolchain/target/build/x86_64-unknown-dross/release' / name)
            put(root / 'toolchain/target/modules/x86_64/vulkan-radv')
            for name in desktop.FONTS:
                put(root / 'desktop/fonts' / name)
            put(root / 'unix/target/native/x86_64-unknown-none/release/unix-netd')
            put(root / 'unix/target/native/x86_64-unknown-linux-musl/release/unix-terminal-bridge')
            put(root / 'unix/target/src/busybox-1.37.0/busybox')
            put(out / 'driver-cargo/x86_64-unknown-linux-musl/release/ethd')
            put(root / 'target/deck-mesa/manifest.json', b'{}')
            put(target / 'x86_64-unknown-uefi/release/dross-boot.efi', b'fixture-loader')
            for path in desktop.mac_firmware(root / 'firmware'):
                put(path)
            args = types.SimpleNamespace(profile='indite', data=False, check=True, full_check=False, bench=True,
                source_sha='a' * 40, boot_return_data=None, trashcan=None, trashcan_in_place=False,
                firmware=root / 'firmware', address=ipaddress.IPv4Interface('192.0.2.2/24'), quake_data=root / 'quake',
                gateway=ipaddress.IPv4Address('192.0.2.1'))
            with patch.object(desktop, 'ROOT', root), patch.object(desktop, 'OUT', out), \
                 patch.object(desktop, 'runtime_root', return_value=b'rootfs'), patch.object(build, 'run'), \
                 contextlib.redirect_stdout(io.StringIO()):
                desktop.stage_mac(args, root / 'mesa', target)
            files = read_bundle((out / 'bundle').read_bytes())
        self.assertEqual(files['selftest-bench'], b'selftest')
        self.assertNotIn('selftest', files)
        self.assertEqual(files['oscar-quake'], b'quake')
        # Quake's folder, in RAM: the user's files, read-only, from ram-assets (no data volume).
        self.assertEqual(files['ram-assets'], b'ram-assets')
        self.assertEqual(files['quake-files'][0x438:0x43a], b'\x53\xef')  # an ext4 superblock
        conf = files['init.conf'].decode().splitlines()
        assets = [i for i, line in enumerate(conf) if line.startswith('native ram-assets ')]
        self.assertEqual(len(assets), 1)
        self.assertIn('%serve=files', conf[assets[0]])
        self.assertIn('@module/quake-files=image', conf[assets[0]])
        self.assertEqual(conf[assets[0] + 1], 'require fsready 60000 7265616479')
        self.assertLess(assets[0], next(i for i, line in enumerate(conf) if line.startswith('native oscar-launcher ')))
        self.assertIn('oscar-quake: quit', desktop.BENCH_QUAKE_DONE)
        self.assertNotIn('oscar-sessioncheck', files)
        conf = files['init.conf'].decode().splitlines()
        self.assertFalse([line for line in conf if 'vkcheck' in line or 'sessioncheck' in line])
        self.assertFalse([line for line in conf if line.startswith(('mount data', 'native fsd'))])
        gpuds = [line for line in conf if line.startswith('native gpud serve')]
        self.assertIn('@gpu0-sensors=client', gpuds[0])
        self.assertIn('@gpu1-sensors=client @gpu1-session=client @gpu1-launcher=client', gpuds[1])
        for channel in ['gpu0-sensors', 'gpu1-sensors', 'gpu1-session', 'gpu1-launcher']:
            self.assertIn(f'channel {channel}', conf)
        # One SSH server, before the workloads; the boot is still a bounded check.
        ssh = [i for i, line in enumerate(conf) if 'dropbear' in line]
        self.assertEqual(len(ssh), 1)
        self.assertLess(ssh[0], conf.index('native-check selftest-bench 0 %mode=bench %pass=1 %cpu=0'))
        self.assertEqual(conf[0], 'check-timeout 240000')
        self.assertIn('boot.trace', files)


if __name__ == '__main__':
    unittest.main()
