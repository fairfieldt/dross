"""The opt-in native AArch64 catalog has an exact executable/grant closure."""
import hashlib
import unittest
import app_catalog


class NativeGpuCatalog(unittest.TestCase):
    def test_default_catalog_bytes_are_unchanged(self):
        expected={
            'x86_64':'1ba70a1e0da4b212a791eb725d266b4582f1269728709d832c8fa6a4816af2b3',
            'aarch64':'c83b0176c4760064a8aa66ddf32ad34a892e70d8c0608df8af383a2a889cbe72',
            'riscv64':'7a6e125c43fee4701ab96f352bfc2a7120c6ddfb2f9efcd3edbd435b99289daa',
        }
        for arch,digest in expected.items():
            self.assertEqual(hashlib.sha256(app_catalog.catalog(arch)).hexdigest(),digest)

    def test_native_apps_request_gpu_and_have_no_remote_graphics_helper(self):
        text=app_catalog.catalog('aarch64',native_gpu=True)
        rows=app_catalog.entries(text)
        gpu={row[0]:row for row in rows if 'gpu' in row[4].split(',')}
        self.assertEqual(set(gpu),{'quake-wgpu','wgpudraw'})
        self.assertEqual(gpu['wgpudraw'][1:5],['oscar-wgpudraw','native','480x320','gpu'])
        self.assertEqual(gpu['quake-wgpu'][1:5],['oscar-quake-session','native','640x400','assets,datagram,gpu'])
        programs={row[1]:b'fixture image' for row in rows}
        programs.update({name:b'fixture helper' for name in ['six-run','oscar-terminal','oscar-quake-wgpu','oscar-quakeserver']})
        manifest=app_catalog.manifest(programs,'a'*40,3,'aarch64',native_gpu=True)
        self.assertEqual(manifest['hardware_only_apps'],['oscar-quake-session','oscar-wgpudraw'])
        self.assertEqual(len(manifest['software_apps']),13)
        self.assertNotIn('oscar-wgpu-service',manifest['programs'])
        for required in ['oscar-wgpudraw','oscar-quake-wgpu','oscar-quakeserver']:
            missing=dict(programs);del missing[required]
            with self.assertRaisesRegex(ValueError,required):
                app_catalog.manifest(missing,'a'*40,3,'aarch64',native_gpu=True)

    def test_native_catalog_is_not_silently_selected_on_other_targets(self):
        for arch in ['x86_64','riscv64','unknown']:
            with self.assertRaises(ValueError):app_catalog.catalog(arch,native_gpu=True)


if __name__=='__main__':unittest.main()
