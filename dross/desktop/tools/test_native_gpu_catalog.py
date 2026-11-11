"""The opt-in native AArch64 catalog has an exact executable/grant closure."""
import hashlib
import unittest
import app_catalog


class NativeGpuCatalog(unittest.TestCase):
    def test_default_catalog_bytes_are_unchanged(self):
        expected={
            'x86_64':'7b4a872085ffa0321c4ad188ad413d6e0c67a8c8677a2bf0ff790d44b666d1e9',
            'aarch64':'a25549b606771d407ce96c7262fb57bd5eda0c780cd97c862c155effafd2bb02',
            'riscv64':'bec5dc6597cb55d896ae1e9b16061897ac90e60cde2977b224b67d93e7706da9',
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
        self.assertEqual(len(manifest['software_apps']),11)
        self.assertNotIn('oscar-wgpu-service',manifest['programs'])
        for required in ['oscar-wgpudraw','oscar-quake-wgpu','oscar-quakeserver']:
            missing=dict(programs);del missing[required]
            with self.assertRaisesRegex(ValueError,required):
                app_catalog.manifest(missing,'a'*40,3,'aarch64',native_gpu=True)

    def test_native_catalog_is_not_silently_selected_on_other_targets(self):
        for arch in ['x86_64','riscv64','unknown']:
            with self.assertRaises(ValueError):app_catalog.catalog(arch,native_gpu=True)


if __name__=='__main__':unittest.main()
