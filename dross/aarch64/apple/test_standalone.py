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


def native_elf(label=b'fixture'):
    data = bytearray(256)
    data[:7] = b'\x7fELF\x02\x01\x01'
    struct.pack_into('<HHIQQQ', data, 16, 2, 183, 1, 0x10080, 64, 0)
    struct.pack_into('<HHH', data, 52, 64, 56, 1)
    struct.pack_into('<IIQQQQQQ', data, 64, 1, 5, 0, 0x10000, 0x10000, len(data), 4096, 4096)
    data[128:128 + len(label)] = label
    return bytes(data)

def tiny_dtb():
    body = struct.pack('>I', 1) + bytes(4) + struct.pack('>II', 2, 9)
    return struct.pack('>10I', 0xd00dfeed, 56 + len(body), 56, 56 + len(body), 40, 17, 16, 0, 0, len(body)) + bytes(16) + body


def archive():
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        info = tarfile.TarInfo('etc/example')
        info.size = 3
        tar.addfile(info, io.BytesIO(b'old'))
    return out.getvalue()


class Packaging(unittest.TestCase):
    def test_hosted_pie_inventory_remains_compatible(self):
        data = bytearray(native_elf())
        struct.pack_into('<H', data, 16, 3)
        struct.pack_into('<Q', data, 24, 128)
        struct.pack_into('<QQ', data, 80, 0, 0)
        from native_elf import inspect
        self.assertEqual(inspect(bytes(data), native=False)['class'], 'hosted')
        with self.assertRaises(ValueError):
            inspect(bytes(data))
        records = standalone.module_inventory({'init': native_elf(), 'linux-app': bytes(data), 'init.conf': b'start linux-app\n'})
        self.assertEqual(records['linux-app']['class'], 'hosted')

    def test_malformed_dtb_rejected(self):
        good = tiny_dtb()
        standalone.validate_dtb(good)
        for offset, value in ((4, len(good)+1), (8, 4), (16, 3), (36, 2**32-1), (56, 99)):
            bad = bytearray(good)
            struct.pack_into('>I', bad, offset, value)
            with self.assertRaises(ValueError):
                standalone.validate_dtb(bytes(bad))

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
        modules.update({name: native_elf(name.encode()) for name in APPLE_SERVICES})
        # Accepted desktop shape: 44 slots -> 40, then eight more fit the unchanged ABI.
        modules.update({f'other{i}': b'x' for i in range(37)})
        conf = '\n'.join(f'native {name} @module/apple-mtp=firmware' for name in APPLE_SERVICES)
        result, text = relocate(modules, conf)
        self.assertEqual(len(result), 40)
        self.assertEqual(unpack(encode(list(result.items()) + [(f'extra{i}', b'x') for i in range(8)]))['init'], b'init')
        with tarfile.open(fileobj=io.BytesIO(result['rootfs.tar'])) as tar:
            self.assertEqual(tar.extractfile('etc/example').read(), b'old')
            for name in APPLE_SERVICES:
                self.assertEqual(tar.extractfile(PREFIX+name).read(), native_elf(name.encode()))
                self.assertIn('native /'+PREFIX+name, text)
                self.assertIn('%program='+name, text)
        self.assertIn('@/'+PREFIX+'apple-mtp=firmware', text)
        collision = dict(modules, **{'rootfs.tar': result['rootfs.tar']})
        with self.assertRaisesRegex(ValueError, 'namespace'):
            relocate(collision, text)
        with self.assertRaises(ValueError):
            relocate(modules, conf, ['init'])

    def test_root_relocation_moves_service_lines(self):
        modules = dict(init=b'init', unixd=b'unixd', **{'rootfs.tar': archive()})
        modules.update({name: native_elf(name.encode()) for name in APPLE_SERVICES})
        _, text = relocate(modules, 'service apple-usbd @typec1=typec\nservice apple-usbd @typec0=typec\n')
        self.assertEqual(text.count('service /'+PREFIX+'apple-usbd '), 2)
        self.assertEqual(text.count('%program=apple-usbd'), 2)

    def test_relocated_native_inventory_and_global_pax_rejection(self):
        modules = {'init':native_elf(), 'unixd':native_elf(), 'rootfs.tar':archive()}
        modules.update({name:native_elf() for name in APPLE_SERVICES})
        moved, config = relocate(modules, 'native apple-smc\n')
        moved['init.conf'] = config.encode()
        records = standalone.module_inventory(moved)
        self.assertEqual(records['root:/'+PREFIX+'apple-smc']['class'], 'native-static')
        bad = io.BytesIO()
        with tarfile.open(fileobj=bad,mode='w',format=tarfile.PAX_FORMAT,pax_headers={'path':'alias'}) as tar:
            info=tarfile.TarInfo('asset');info.size=1;tar.addfile(info,io.BytesIO(b'x'))
        for original in [bad.getvalue(), archive()[:1024] + bad.getvalue()]:
            with self.assertRaisesRegex(ValueError,'global PAX'):
                relocate(dict(modules, **{'rootfs.tar':original}), 'native apple-smc\n')
        moved['rootfs.tar'] = archive()
        with self.assertRaisesRegex(ValueError,'missing relocated'):
            standalone.module_inventory(moved)

    def test_native_layout(self):
        image = bytearray(64)
        image[56:60] = b'ARM\x64'
        struct.pack_into('<QQ', image, 16, 4096, 2)
        dtb = tiny_dtb()
        modules = [('init', native_elf()), ('init.conf', b'conf'), ('boot-epoch', b'123')]
        package = standalone.payload(image, dtb, encode(modules))
        self.assertEqual(package[:len(dtb)], dtb)
        at = len(dtb) + len(standalone.INITRAMFS)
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
            dtb = tiny_dtb()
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
            (desktop / 'desktop.bundle').write_bytes(encode([('init', native_elf()), ('init.conf', b'x')]))
            (desktop / 'manifest.json').write_text(json.dumps(dict(source=subprocess.check_output(['git', '-C', str(standalone.ROOT), 'rev-parse', 'HEAD'], text=True).strip(), dirty=False, files={name: {'sha256': hashlib.sha256((desktop/name).read_bytes()).hexdigest()} for name in ['kernel.Image', 'desktop.bundle']})))
            command = [sys.executable, str(Path(standalone.__file__)), '--tools', str(tools),
                       '--desktop', str(desktop), '--out', str(out)]
            # A historical unpatched tools manifest must fail before writing the candidate.
            self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)
            self.assertFalse(out.exists())
            manifest['dross_initrd_alignment'] = 16384
            manifest['dross_native_rtc'] = 'smc-clkm-pmic-offset-v1'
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


class IntegrationSafety(unittest.TestCase):
    def modules(self):
        return dict(init=native_elf(), unixd=native_elf(), **{'rootfs.tar': archive()}, **{name:native_elf(name.encode())for name in APPLE_SERVICES})
    def test_private_power_and_program_override_refuse(self):
        for conf in ['native powerd @restart=smc-restart', 'native apple-smc %program=wrong', 'native apple-smc %program=apple-smc %program=apple-smc', 'native apple-smc @!module/apple-mtp=firmware']:
            with self.assertRaises(ValueError):relocate(self.modules(),conf)
    def test_root_prefix_bytes_and_long_pax_assets_are_preserved(self):
        out=io.BytesIO()
        with tarfile.open(fileobj=out,mode='w',format=tarfile.PAX_FORMAT)as tar:
            for name in ['usr/lib/long/'+('x'*110),'etc/override','etc/override']:
                entry=tarfile.TarInfo(name);entry.size=3;entry.pax_headers={'mtime':'1.5'};tar.addfile(entry,io.BytesIO(b'old'))
        original=out.getvalue();modules=self.modules();modules['rootfs.tar']=original
        result,_=relocate(modules,'native apple-smc')
        # First new member follows the byte-exact old member stream.
        at=result['rootfs.tar'].index((PREFIX+'apple-usbd').encode())
        self.assertEqual(result['rootfs.tar'][:at],original[:at])
        with tarfile.open(fileobj=io.BytesIO(result['rootfs.tar']))as tar:self.assertEqual(tar.extractfile('usr/lib/long/'+('x'*110)).read(),b'old')
    def test_driver_module_inventory(self):
        # A Vulkan driver module (toolchain/driver-module): a shared object with code and no entry, never run by init.
        module = bytearray(native_elf())
        struct.pack_into('<H', module, 16, 3)
        struct.pack_into('<Q', module, 24, 0)
        struct.pack_into('<QQ', module, 80, 0, 0)
        records = standalone.module_inventory({'init': native_elf(), 'vulkan-honeykrisp': bytes(module), 'init.conf': b''})
        self.assertEqual(records['vulkan-honeykrisp']['class'], 'driver-module')
        # A native line may not name it, and an executable with no entry is still refused.
        with self.assertRaises(ValueError):
            standalone.module_inventory({'init': native_elf(), 'vulkan-honeykrisp': bytes(module),
                                         'init.conf': b'native vulkan-honeykrisp\n'})
        noentry = bytearray(native_elf())
        struct.pack_into('<Q', noentry, 24, 0)
        with self.assertRaises(ValueError):
            standalone.module_inventory({'init': native_elf(), 'tool': bytes(noentry), 'init.conf': b''})

    def test_native_elf_malformed_dynamic_wx_and_wrong_arch_reject(self):
        from native_elf import inspect
        good=native_elf();self.assertEqual(inspect(good)['entry'],0x10080)
        for at,fmt,value in [(18,'<H',62),(64,'<I',3),(68,'<I',7),(24,'<Q',0),(104,'<Q',2**64-1)]:
            bad=bytearray(good);struct.pack_into(fmt,bad,at,value)
            with self.assertRaises(ValueError):inspect(bad)


if __name__ == '__main__':
    unittest.main()
