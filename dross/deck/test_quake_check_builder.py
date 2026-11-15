#!/usr/bin/env python3
"""The Deck check's GPU game (--check): Quake's timedemo on the RADV driver module, its init.conf, its modules, and the
verdict its script draws from Quake's own log lines."""
import contextlib
import importlib.util
import io
import ipaddress
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import types
import unittest
from unittest.mock import patch
import build

spec = importlib.util.spec_from_file_location('quake_check_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'user/init/tools'))
import init_conf_check

TIMEDEMO = '6,900,30000000,-;969 frames 16.2 seconds 59.8 fps\n'
QUIT = '6,950,40000000,-;oscar-quake: quit\n'


def timing(shown, gpu, cpu):
    return (f'6,800,20000000,-;oscar-quake: timing seconds=10.0 frames={shown} shown={shown} dropped=0 gpu_copied={gpu} '
            f'cpu_copied={cpu} interval_ms=16.667/20.100 fence_ms=2.000/3.000 server_ms=1.000/2.000\n')


def read_bundle(raw):
    files, at = {}, 8
    while True:
        n = struct.unpack_from('<H', raw, at)[0]; at += 2
        if not n:
            return files
        name = raw[at:at + n].decode(); at += n
        size = struct.unpack_from('<Q', raw, at)[0]; at += 8
        files[name] = raw[at:at + size]; at += size


def args(firmware, **overrides):
    return types.SimpleNamespace(**{**dict(
        profile='deck', firmware=firmware, check=True, s3_cycles=None, display_core=False, data=False, sd_data=False,
        wifi_credentials=None, six=False, quake_data=None, proxy=None, webb3_at=None, webb3=desktop.WEBB3_SERVER,
        address=ipaddress.IPv4Interface('192.168.0.206/24'), gateway=ipaddress.IPv4Address('192.168.0.1'),
        source_sha='0' * 40, boot_return_data=None), **overrides})


class QuakeCheckScript(unittest.TestCase):
    def verdict(self, log):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'kernel.log'
            path.write_text(log)
            script = desktop.QUAKE_CHECK.replace('log=/tmp/quake-check.log', f'log={path}').replace('kmsg "$log"', ':')
            return subprocess.run(['sh', '-c', script], capture_output=True, text=True)

    def test_passes_with_the_timedemo_gpu_copied_frames_and_a_quit(self):
        result = self.verdict(timing(600, 600, 0) + TIMEDEMO + timing(590, 590, 0) + QUIT)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn('969 frames 16.2 seconds 59.8 fps', result.stdout)
        self.assertIn('quake check: timing lines=2 shown=1190 dropped=0 gpu_copied=1190 cpu_copied=0', result.stdout)
        self.assertIn('quake check: PASS', result.stdout)

    def test_fails_without_any_of_its_lines(self):
        good = [timing(600, 600, 0), TIMEDEMO, QUIT]
        for missing in range(3):
            log = ''.join(line for i, line in enumerate(good) if i != missing)
            self.assertNotEqual(self.verdict(log).returncode, 0, missing)

    def test_fails_on_frames_copied_by_the_cpu_or_none_shown(self):
        for line in [timing(600, 599, 1), timing(600, 0, 600), timing(0, 0, 0)]:
            self.assertNotEqual(self.verdict(line + TIMEDEMO + QUIT).returncode, 0, line)


class QuakeCheckConf(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.firmware = Path(self.temporary.name)
        for name in desktop.FW_NAMES:
            (self.firmware / f'vangogh_{name}.bin').write_bytes(b'fw')

    def tearDown(self):
        self.temporary.cleanup()

    def test_every_deck_check_but_s3_runs_quake(self):
        self.assertTrue(desktop.quake_check(args(self.firmware)))
        self.assertFalse(desktop.quake_check(args(self.firmware, s3_cycles=2)))
        self.assertFalse(desktop.quake_check(args(self.firmware, check=False)))
        self.assertFalse(desktop.quake_check(args(self.firmware, profile='indite')))

    def test_quake_runs_after_the_checks_and_its_verdict_comes_before_the_reboot(self):
        conf = desktop.grant_vulkan_driver(desktop.deck_conf(args(self.firmware)))
        at = lambda text: next(i for i, line in enumerate(conf) if text in line)
        order = [at('oscar-raycheck'), at('oscar-sessioncheck'), at('broker '), at('native ram-assets'),
                 at('native oscar-session'), at('native oscar-launcher'), at(desktop.QUAKE_CHECK_SCRIPT), conf.index('reboot')]
        self.assertEqual(order, sorted(order))
        self.assertEqual(init_conf_check.check('\n'.join(conf) + '\n'), [])
        # The session check leaves the seat, and the scanout, to Quake's session.
        self.assertIn('@+seat=input', conf[at('oscar-sessioncheck')])
        self.assertIn('@+scanout=scanout', conf[at('oscar-sessioncheck')])
        launcher = conf[at('native oscar-launcher')]
        for word in ['%start=quake', '@module/oscar-quake=module/oscar-quake', '@gpu-quake-launcher=gpu', '%gpu-bus=4',
                     '@module/vulkan-radv=vulkan-driver', '%vulkan-driver=vulkan-radv', '@services=services']:
            self.assertIn(word, launcher.split())
        self.assertIn('@gpu-quake-session=gpu', conf[at('native oscar-session')].split())
        self.assertIn('%rotation=90', conf[at('native oscar-session')].split())
        gpud = conf[at('native gpud')]
        self.assertIn('@gpu-quake-session=client @gpu-quake-launcher=client', gpud)
        self.assertEqual(conf[at(desktop.QUAKE_CHECK_SCRIPT)], f'check busybox 0 sh /{desktop.QUAKE_CHECK_SCRIPT}')
        # Quake's files come from RAM: the check reads no data volume.
        self.assertEqual(conf[at('native ram-assets') + 1], 'require fsready 60000 7265616479')
        self.assertFalse([line for line in conf if line.startswith(('mount data', 'native fsd'))])

    def test_the_s3_image_has_no_quake(self):
        conf = '\n'.join(desktop.deck_conf(args(self.firmware, s3_cycles=2, display_core=True)))
        for absent in ['oscar-quake', 'ram-assets', 'quake-check']:
            self.assertNotIn(absent, conf)

    def test_the_mac_bench_shares_the_timedemo(self):
        lines = desktop.bench_lines('ENV', 'GEO', 'VALUES', ['native gpud serve A', 'native gpud serve B'], 'start SSH')
        shared = desktop.quake_timedemo_lines('GEO', 'VALUES', 'gpu1', 6, 'benchfiles')
        for line in shared:
            self.assertIn(line, lines)


class QuakeCheckBundle(unittest.TestCase):
    def test_check_bundle_has_quake_its_files_and_its_script(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'dross'; out = root / 'target/deck-desktop'; target = out / 'cargo'
            def put(path, data=b'fixture'):
                path.parent.mkdir(parents=True, exist_ok=True); path.write_bytes(data)
            native = target / 'x86_64-unknown-none/release'
            for name in ['init', 'dross', 'pcid', 'usbd', 'deck-watchdog', 'deck-input', 'deck-power', 'acpid', 'unixd',
                         'fsd', 'serviced']:
                put(native / name, b'\x7fELF\x02\x01\x01' + b'\0' * 9 + struct.pack('<HH', 2, 62) + b'\0' * 64
                    if name == 'init' else name.encode())
            for name in ['oscar-session', 'oscar-terminal', 'oscar-sessioncheck', 'oscar-launcher']:
                put(root / 'desktop/target/x86_64-unknown-none/release' / name, name.encode())
            for name in ['oscar-scanoutcheck', 'oscar-windowpowercheck']:
                put(root / 'desktop/target/gpu-musl/bin' / name)
            put(root / 'toolchain/target/build/x86_64-unknown-dross/release/oscar-quake', b'quake')
            for name in ['gpud', 'oscar-windowd-gpu']:
                put(root / 'toolchain/target/build/x86_64-unknown-dross/release' / name)
            put(root / 'toolchain/target/modules/x86_64/vulkan-radv', b'radv')
            put(out / 'ram-assets-cargo/x86_64-unknown-none/release/ram-assets', b'ram-assets')
            put(root / 'quake/id1/pak0.pak', b'PACK' + b'\0' * 8)
            for name in desktop.FONTS:
                put(root / 'desktop/fonts' / name)
            put(root / 'unix/target/native/x86_64-unknown-none/release/unix-netd')
            put(root / 'unix/target/native/x86_64-unknown-linux-musl/release/unix-terminal-bridge')
            put(root / 'unix/target/src/busybox-1.37.0/busybox')
            put(root / 'target/deck-mesa/manifest.json', b'{}')
            put(target / 'x86_64-unknown-uefi/release/dross-boot.efi', b'fixture-loader')
            firmware = root / 'firmware'
            for name in desktop.FW_NAMES:
                put(firmware / f'vangogh_{name}.bin')
            check = args(firmware, quake_data=root / 'quake')
            with patch.object(desktop, 'ROOT', root), patch.object(desktop, 'OUT', out), \
                 patch.object(desktop, 'runtime_root', return_value=b'rootfs'), patch.object(build, 'run'), \
                 patch.object(desktop, 'native_gpu_grants', return_value='@acpi-vfct=vfct'), \
                 contextlib.redirect_stdout(io.StringIO()):
                desktop.stage(check, root / 'mesa', target)
            files = read_bundle((out / 'bundle').read_bytes())
        self.assertEqual(files['oscar-quake'], b'quake')
        self.assertEqual(files['oscar-launcher'], b'oscar-launcher')
        self.assertEqual(files['vulkan-radv'], b'radv')
        self.assertEqual((files['fsd'], files['serviced'], files['ram-assets']), (b'fsd', b'serviced', b'ram-assets'))
        self.assertEqual(files['quake-files'][0x438:0x43a], b'\x53\xef')  # an ext4 superblock
        self.assertIn(b'quake oscar-quake native', files['apps.conf'])
        conf = files['init.conf'].decode().splitlines()
        self.assertIn(f'check busybox 0 sh /{desktop.QUAKE_CHECK_SCRIPT}', conf)
        self.assertEqual(conf[0], 'check-timeout 45000')


if __name__ == '__main__':
    unittest.main()
