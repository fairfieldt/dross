"""The opt-in native AArch64 catalog has an exact executable/grant closure."""
import unittest
import app_catalog


class NativeGpuCatalog(unittest.TestCase):
    def test_architecture_lists_are_their_reference_platforms(self):
        for arch,name in app_catalog.ARCH_PLATFORM.items():
            self.assertEqual(app_catalog.catalog(arch),app_catalog.apps_conf(name))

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
        self.assertEqual(len(manifest['software_apps']),len(app_catalog.entries(app_catalog.apps_conf('aarch64'))))
        self.assertNotIn('oscar-wgpu-service',manifest['programs'])
        for required in ['oscar-wgpudraw','oscar-quake-wgpu','oscar-quakeserver']:
            missing=dict(programs);del missing[required]
            with self.assertRaisesRegex(ValueError,required):
                app_catalog.manifest(missing,'a'*40,3,'aarch64',native_gpu=True)

    def test_native_catalog_is_not_silently_selected_on_other_targets(self):
        for arch in ['x86_64','riscv64','unknown']:
            with self.assertRaises(ValueError):app_catalog.catalog(arch,native_gpu=True)


if __name__=='__main__':unittest.main()
