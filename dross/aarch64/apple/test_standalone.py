import importlib.util
import tempfile
import subprocess
import gzip
import io
from pathlib import Path
import struct
import sys
import tarfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import standalone
from root_modules import relocate, APPLE_SERVICES, PREFIX
from pack import encode, unpack, pack


def archive():
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        info = tarfile.TarInfo('etc/example')
        info.size = 3
        tar.addfile(info, io.BytesIO(b'old'))
    return out.getvalue()


class Packaging(unittest.TestCase):
    def test_legacy_roundtrip_and_limits(self):
        entries = [(f'm{i}', bytes([i+1])) for i in range(48)]
        self.assertEqual(unpack(encode(entries)), dict(entries))
        for bad in ([], entries + [('extra', b'x')], [('x', b'a'), ('x', b'b')], [('x/y', b'x')]):
            with self.assertRaises(ValueError):
                encode(bad)

    def test_legacy_pack_defaults(self):
        target = standalone.ROOT / 'target/independent-tests'
        target.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=target) as directory:
            source = Path(directory) / 'init'
            source.write_bytes(b'code')
            output = Path(directory) / 'bundle'
            pack(output, [('init', source)])
            modules = unpack(output.read_bytes())
            self.assertEqual(modules['init'], b'code')
            self.assertEqual(len(modules['entropy.seed']), 32)
            self.assertGreater(int(modules['boot-epoch']), 0)
            pack(output, [('init', source)], include_entropy=False)
            self.assertNotIn('entropy.seed', unpack(output.read_bytes()))

    def test_reject_corrupt_old_format(self):
        good = encode([('init', b'code'), ('init.conf', b'conf')])
        for data in (b'DROSSRV2'+good[8:], good[:4000], good[:-4095]):
            with self.assertRaises(ValueError):
                unpack(data)
        for offset, fmt, value in ((8, '<Q', 49), (80, '<Q', 4097), (96+64, '<Q', 4096),
                                   (88, '<Q', 2**64-1)):
            data = bytearray(good)
            struct.pack_into(fmt, data, offset, value)
            with self.assertRaises(ValueError):
                unpack(data)

    def test_root_relocation_preserves_bootstrap_and_grants(self):
        modules = dict(init=b'init', unixd=b'unixd', **{'rootfs.tar': archive()})
        modules.update({name: name.encode() for name in APPLE_SERVICES})
        # Accepted desktop shape: 44 slots -> 40, then eight more fit the unchanged ABI.
        modules.update({f'other{i}': b'x' for i in range(37)})
        conf = '\n'.join(f'native {name} @module/apple-mtp=firmware' for name in APPLE_SERVICES)
        result, text = relocate(modules, conf)
        self.assertEqual(len(result), 40)
        self.assertEqual(unpack(encode(list(result.items()) + [(f'extra{i}', b'x') for i in range(8)]))['init'], b'init')
        with tarfile.open(fileobj=io.BytesIO(result['rootfs.tar'])) as tar:
            self.assertEqual(tar.extractfile('etc/example').read(), b'old')
            for name in APPLE_SERVICES:
                self.assertEqual(tar.extractfile(PREFIX+name).read(), name.encode())
                self.assertIn('native /'+PREFIX+name, text)
                self.assertIn('%program='+name, text)
        self.assertIn('@/'+PREFIX+'apple-mtp=firmware', text)
        collision = dict(modules, **{'rootfs.tar': result['rootfs.tar']})
        with self.assertRaisesRegex(ValueError, 'namespace'):
            relocate(collision, text)
        with self.assertRaises(ValueError):
            relocate(modules, conf, ['init'])

    def test_native_layout(self):
        image = bytearray(64)
        image[56:60] = b'ARM\x64'
        struct.pack_into('<QQ', image, 16, 4096, 2)
        dtb = b'\xd0\x0d\xfe\xed' + struct.pack('>I', 40) + bytes(32)
        modules = [('init', b'code'), ('init.conf', b'conf'), ('boot-epoch', b'123')]
        package = standalone.payload(image, dtb, encode(modules))
        self.assertEqual(package[:40], dtb)
        at = 40 + len(standalone.INITRAMFS)
        size = struct.unpack_from('<I', package, at)[0]
        at += 4
        self.assertEqual(unpack(package[at:at+size]), dict(modules[:2]))
        self.assertEqual(gzip.decompress(package[at+size:]), image)
        for bad in (encode(modules + [('entropy.seed', b'x'*32)]), encode([('init', b'x')])):
            with self.assertRaises(ValueError):
                standalone.payload(image, dtb, bad)
        for header in (bytes(64), bytes(image[:16])+bytes(48)):
            with self.assertRaises(ValueError):
                standalone.payload(header, dtb, encode(modules))

    def test_cli_manifest_contract(self):
        import hashlib
        import json
        target = standalone.ROOT / 'target/independent-tests'
        target.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=target) as directory:
            top = Path(directory)
            tools, desktop, out = top / 'tools', top / 'desktop', top / 'out'
            binary = tools / 'vendor/m1n1/build/m1n1.bin'
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b'test loader fixture')
            dtb = b'\xd0\x0d\xfe\xed' + struct.pack('>I', 40) + bytes(32)
            (tools / 't8112-j413.dtb').write_bytes(dtb)
            manifest = dict(m1n1_revision=standalone.M1N1, personalized=False,
                            m1n1_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                            dtb_sha256=hashlib.sha256(dtb).hexdigest())
            receipt = tools / 'host-tools.json'
            receipt.write_text(json.dumps(manifest))
            desktop.mkdir()
            image = bytearray(64)
            image[56:60] = b'ARM\x64'
            struct.pack_into('<QQ', image, 16, 4096, 2)
            (desktop / 'kernel.Image').write_bytes(image)
            (desktop / 'desktop.bundle').write_bytes(encode([('init', b'x'), ('init.conf', b'x')]))
            command = [sys.executable, str(Path(standalone.__file__)), '--tools', str(tools),
                       '--desktop', str(desktop), '--out', str(out)]
            # A historical unpatched tools manifest must fail before writing the candidate.
            self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)
            self.assertFalse(out.exists())
            manifest['dross_initrd_alignment'] = 16384
            receipt.write_text(json.dumps(manifest))
            subprocess.run(command, check=True)
            record = json.loads((out / 'manifest.json').read_text())
            self.assertEqual(record['boot_sha256'], hashlib.sha256((out / 'boot.bin').read_bytes()).hexdigest())
            manifest['dtb_sha256'] = '0' * 64
            receipt.write_text(json.dumps(manifest))
            self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)

    def test_native_loader_alignment(self):
        spec = importlib.util.spec_from_file_location('host_setup', Path(__file__).with_name('host-setup.py'))
        setup = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(setup)
        # Use the pinned source cache when present; this test does not fetch or contact a device.
        cached = standalone.ROOT.parent / 'target/independent-reference/src/payload.c'
        if not cached.exists():
            self.skipTest('pinned m1n1 reference cache not present')
        original = cached.read_text()
        self.assertEqual(__import__('hashlib').sha256(original.encode()).hexdigest(),
                         'de74bde843609bce57e14bece6a502ba9dfbdf3ad3fb76b05c270285b2663d57')
        patched = setup.align_initrd_source(original)
        function = patched[patched.index('static void *load_cpio('):patched.index('static void *load_kernel(')]
        harness = r'''#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <assert.h>
typedef uint8_t u8; typedef uint64_t u64;
#define SZ_16K 16384
static void *loaded; static size_t loaded_size;
static void kboot_set_initrd(void *p, size_t size) {loaded=p;loaded_size=size;}
static void *heapblock_alloc_aligned(size_t size, size_t alignment) {
    void *p=NULL; assert(!posix_memalign(&p,alignment,size)); return p;
}
''' + function + r'''
int main(void) {
    unsigned char *p=heapblock_alloc_aligned(32768,16384);memset(p,0x5a,32768);
    assert(load_cpio(p+3,4096)==p+3+4096);
    assert(!((uintptr_t)loaded & 16383));assert(loaded_size==4096);
    assert(!memcmp(loaded,p+3,4096));free(loaded);
    assert(load_cpio(p,4096)==p+4096);assert(loaded==p);
    assert(load_cpio(p,0)==NULL);free(p);return 0;
}
'''
        build = standalone.ROOT.parent / 'target/independent-tests'
        build.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=build) as directory:
            source = Path(directory) / 'alignment.c'
            binary = Path(directory) / 'alignment'
            source.write_text(harness)
            subprocess.run(['cc', '-Wall', '-Wextra', '-Werror', str(source), '-o', str(binary)], check=True)
            subprocess.run([str(binary)], check=True)


if __name__ == '__main__':
    unittest.main()
