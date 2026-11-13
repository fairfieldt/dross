"""m1n1's own chainload code, with dross's rollback patch, reading dross-boot from a disk image.

The image has 4 KiB blocks like hallow's SSD, a GPT with an APFS-typed entry and a FAT32 dross-boot partition
formatted with 4 KiB sectors by mtools, and files laid out by stage2_slots.py. chainload-host runs m1n1's
chainload.rs, gpt.rs and nvme.rs against it. Needs the chainloading host tools and mtools; skips otherwise.
"""
import json
import os
import re
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import uuid
import zlib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import stage2_slots

BLOCK = 4096
# The chainloading host tools under test; DROSS_CHAINLOAD_TOOLS picks another build, such as one without fast reads.
TOOLS = Path(os.environ.get('DROSS_CHAINLOAD_TOOLS', ROOT / 'dross/target/install-tools'))
FAT_FIRST, FAT_BLOCKS = 256, 81920   # 320 MiB at 1 MiB: FAT32 needs at least 65525 clusters
APFS = uuid.UUID('7C3457EF-0000-11AA-AA11-00306543ECAC')
FAT_TYPE = uuid.UUID('EBD0A0A2-B9E5-4433-87C0-68B6B72699C7')


def gpt_disk(path, boot_guid, blocks=FAT_FIRST + FAT_BLOCKS + 64):
    entries = bytearray(128 * 128)
    def put(i, kind, unique, first, last, name):
        struct.pack_into('<16s16sQQQ', entries, i * 128, kind.bytes_le, unique.bytes_le, first, last, 0)
        entries[i * 128 + 56:i * 128 + 56 + len(name) * 2] = name.encode('utf-16-le')
    put(0, APFS, uuid.uuid4(), 6, FAT_FIRST - 1, 'Container')
    put(1, FAT_TYPE, boot_guid, FAT_FIRST, FAT_FIRST + FAT_BLOCKS - 1, 'dross-boot')
    header = bytearray(BLOCK)
    struct.pack_into('<8s4sIIIQQQQ16sQIII', header, 0, b'EFI PART', b'\0\0\1\0', 92, 0, 0, 1, blocks - 1, 6,
                     blocks - 34, uuid.uuid4().bytes_le, 2, 128, 128, zlib.crc32(entries))
    struct.pack_into('<I', header, 16, zlib.crc32(header[:92]))
    with open(path, 'wb') as disk:
        disk.truncate(blocks * BLOCK)
        disk.seek(BLOCK)
        disk.write(header)
        disk.write(entries)


class ChainloadHostTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        host = TOOLS / 'host-tools.json'
        if not host.exists() or not shutil.which('mformat') or not shutil.which('mcopy'):
            raise unittest.SkipTest('needs host-setup.py --chainloading --out dross/target/install-tools and mtools')
        manifest = json.loads(host.read_text())
        cls.fastread = bool(manifest.get('dross_chainload_fastread'))
        cls.trial = bool(manifest.get('dross_chainload_trial'))
        cls.work = ROOT / 'target/chainload-host-tests'
        cls.work.mkdir(parents=True, exist_ok=True)
        env = dict(os.environ, M1N1_SOURCE=manifest['source_cache'],
                   CARGO_TARGET_DIR=str(ROOT / 'target/chainload-host' / TOOLS.name))
        subprocess.run(['cargo', 'build', '--offline', '--quiet', '--manifest-path', str(HERE / 'chainload-host/Cargo.toml')],
                       env=env, check=True)
        cls.host = ROOT / 'target/chainload-host' / TOOLS.name / 'debug/chainload-host'
        built = subprocess.run(['cargo', 'build', '--quiet', '-p', 'boot-slots', '--features', 'host', '--bin', 'boot-slots-host',
                                '--target', 'aarch64-apple-darwin'], cwd=ROOT / 'dross')
        tool = ROOT / 'dross/target/aarch64-apple-darwin/debug/boot-slots-host'
        cls.slots_tool = tool if built.returncode == 0 and tool.exists() else None

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(dir=self.work))
        self.guid = uuid.uuid4()
        self.disk = self.tmp / 'disk.img'
        gpt_disk(self.disk, self.guid)
        image = f'{self.disk}@@{FAT_FIRST * BLOCK}'
        subprocess.run(['mformat', '-i', image, '-M', str(BLOCK), '-T', str(FAT_BLOCKS), '-F', '-v', 'DROSSBOOT', '::'],
                       check=True, capture_output=True)
        self.image = image
        self.root = self.tmp / 'root'
        self.root.mkdir()

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def make(self, name, size, seed):
        path = self.tmp / name
        path.write_bytes(bytes((seed + i * 7) & 255 for i in range(256)) * (size // 256))
        return path

    def publish(self):
        """Copy the slot directory into the FAT partition, replacing what's there."""
        subprocess.run(['mdeltree', '-i', self.image, '::dross'], capture_output=True)
        subprocess.run(['mcopy', '-s', '-i', self.image, str(self.root / 'dross'), '::'], check=True)

    def load(self, spec, last_failed=False):
        out = self.tmp / 'loaded.bin'
        out.unlink(missing_ok=True)
        env = dict(os.environ, DROSS_LAST_FAILED='1' if last_failed else '0')
        result = subprocess.run([self.host, self.disk, spec, out], capture_output=True, text=True, env=env)
        return (out.read_bytes() if result.returncode == 0 else None), result.stdout

    def spec(self):
        return f'{self.guid};dross/boot.bin;dross/rollback;dross/previous.bin'

    def test_current_previous_rollback_and_fallback(self):
        first = self.make('first.bin', 40 << 20, 1)   # large enough to span many FAT clusters
        second = self.make('second.bin', 3 << 20, 2)
        stage2_slots.install(self.root, first)
        self.publish()
        loaded, log = self.load(self.spec())
        self.assertEqual(loaded, first.read_bytes(), log)
        slots = stage2_slots.install(self.root, second)
        self.assertEqual(slots['previous'], stage2_slots.sha(first))
        self.publish()
        self.assertEqual(self.load(self.spec())[0], second.read_bytes())
        # The marker selects the previous image.
        stage2_slots.rollback(self.root)
        self.publish()
        loaded, log = self.load(self.spec())
        self.assertEqual(loaded, first.read_bytes())
        self.assertIn('Rollback marker dross/rollback present', log)
        stage2_slots.clear(self.root)
        self.publish()
        self.assertEqual(self.load(self.spec())[0], second.read_bytes())
        # A current image that can't be opened falls back.
        (self.root / 'dross/boot.bin').unlink()
        self.publish()
        loaded, log = self.load(self.spec())
        self.assertEqual(loaded, first.read_bytes())
        self.assertIn("can't be opened", log)

    def test_plain_spec_and_wrong_partition(self):
        stage2_slots.install(self.root, self.make('only.bin', 1 << 20, 3))
        self.publish()
        self.assertEqual(self.load(f'{self.guid};dross/boot.bin')[0], (self.tmp / 'only.bin').read_bytes())
        self.assertIsNone(self.load(f'{uuid.uuid4()};dross/boot.bin')[0])
        self.assertIsNone(self.load(f'{self.guid};dross/missing.bin')[0])

    def commands(self, log):
        return int(re.search(r'NVMe read commands: (\d+)', log).group(1))

    def test_large_image_in_few_commands(self):
        if not self.fastread:
            self.skipTest('host tools without fast reads')
        size = 40 << 20
        stage2_slots.install(self.root, self.make('big.bin', size, 5))
        self.publish()
        loaded, log = self.load(self.spec())
        self.assertEqual(loaded, (self.tmp / 'big.bin').read_bytes())
        # One command per MiB of data, plus GPT, FAT and directory reads; single blocks would be over 10,000.
        self.assertLess(self.commands(log), size // (1 << 20) * 2 + 100, log)

    def test_image_filling_the_partition(self):
        # The last read-ahead runs into the end of the disk image and must fall back to the blocks asked for.
        info = subprocess.run(['minfo', '-i', self.image, '::'], capture_output=True, text=True, check=True).stdout
        free = subprocess.run(['mdir', '-i', self.image, '::'], capture_output=True, text=True).stdout
        match = re.search(r'([\d ]+) bytes free', free)
        size = int(match.group(1).replace(' ', '')) // 256 * 256 - (64 << 10)   # room for the slot files
        stage2_slots.install(self.root, self.make('full.bin', size, 6))
        self.publish()
        loaded, log = self.load(f'{self.guid};dross/boot.bin')
        self.assertEqual(loaded, (self.tmp / 'full.bin').read_bytes(), info + log)

    def slots(self, *args):
        """boot-slots (user/boot-slots), the slot writer the running dross uses, on this image's FAT partition."""
        result = subprocess.run([self.slots_tool, self.disk, str(FAT_FIRST * BLOCK), str(FAT_BLOCKS), *map(str, args)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def fsck(self):
        """macOS's own FAT check finds nothing to repair after boot-slots wrote the volume."""
        if not shutil.which('fsck_msdos'):
            return
        part = self.tmp / 'part.img'
        with open(self.disk, 'rb') as disk, open(part, 'wb') as out:
            disk.seek(FAT_FIRST * BLOCK)
            out.write(disk.read(FAT_BLOCKS * BLOCK))
        result = subprocess.run(['fsck_msdos', '-n', str(part)], capture_output=True, text=True)
        part.unlink()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_boot_slots_writes_what_m1n1_loads(self):
        if not self.slots_tool:
            self.skipTest('boot-slots-host not built')
        first = self.make('first.bin', 40 << 20, 11)
        second = self.make('second.bin', 7 << 20, 12)
        self.slots('install', first)
        self.slots('install', second)
        self.fsck()
        self.assertEqual(self.load(self.spec())[0], second.read_bytes())
        self.slots('rollback')
        loaded, log = self.load(self.spec())
        self.assertEqual(loaded, first.read_bytes())
        self.assertIn('Rollback marker dross/rollback present', log)
        self.slots('clear')
        self.assertEqual(self.load(self.spec())[0], second.read_bytes())
        # A failed trial: revert makes the old image current again.
        third = self.make('third.bin', 5 << 20, 13)
        self.assertIn('trial: true', self.slots('install', third, '--trial'))
        self.assertEqual(self.load(self.spec())[0], third.read_bytes())
        self.assertIn('trial: false', self.slots('revert'))
        self.assertEqual(self.load(self.spec())[0], second.read_bytes())
        self.fsck()

    def test_trial_falls_back_after_a_failed_start(self):
        if not self.trial:
            self.skipTest('host tools without the trial patch')
        if not self.slots_tool:
            self.skipTest('boot-slots-host not built')
        old = self.make('old.bin', 6 << 20, 21)
        new = self.make('new.bin', 5 << 20, 22)
        self.slots('install', old)
        self.slots('install', new, '--trial')
        spec = self.spec() + ';dross/trial'
        # A trial start: the new image, marked as a trial (stage 1 then arms the watchdog).
        loaded, log = self.load(spec, last_failed=False)
        self.assertEqual(loaded, new.read_bytes(), log)
        self.assertIn('TRIAL BOOT', log)
        # The trial reset: the next start loads the old image, and isn't a trial; twice in a row the same.
        for _ in range(2):
            loaded, log = self.load(spec, last_failed=True)
            self.assertEqual(loaded, old.read_bytes(), log)
            self.assertIn('the last start failed', log)
            self.assertNotIn('TRIAL BOOT', log)
            self.assertIn('PREVIOUS SLOT', log)
        # Confirmed (booted OK): no trial, and a failed start no longer changes the choice.
        self.slots('confirm')
        loaded, log = self.load(spec, last_failed=True)
        self.assertEqual(loaded, new.read_bytes(), log)
        self.assertNotIn('TRIAL BOOT', log)
        # Specs without a trial element behave as before.
        self.assertEqual(self.load(self.spec(), last_failed=True)[0], new.read_bytes())

    def test_rollback_needs_a_previous_image(self):
        with self.assertRaises(SystemExit):
            stage2_slots.rollback(self.root)
        stage2_slots.install(self.root, self.make('one.bin', 1 << 20, 4))
        with self.assertRaises(SystemExit):
            stage2_slots.rollback(self.root)


if __name__ == '__main__':
    unittest.main()
