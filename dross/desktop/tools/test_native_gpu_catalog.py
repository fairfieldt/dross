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
        # The browser asks for the GPU too, but renders on the CPU without one: it is no hardware-only app.
        self.assertEqual(set(gpu),{'wgpudraw','browser'})
        self.assertEqual(gpu['wgpudraw'][1:5],['oscar-wgpudraw','native','480x320','gpu'])
        programs={row[1]:b'fixture image' for row in rows}
        programs.update({name:b'fixture helper' for name in ['six-run','oscar-terminal','oscar-native-supervisor']})
        manifest=app_catalog.manifest(programs,'a'*40,3,'aarch64',native_gpu=True)
        self.assertEqual(manifest['hardware_only_apps'],['oscar-wgpudraw'])
        self.assertEqual(len(manifest['software_apps']),len(app_catalog.entries(app_catalog.apps_conf('aarch64'))))
        missing=dict(programs);del missing['oscar-wgpudraw']
        with self.assertRaisesRegex(ValueError,'oscar-wgpudraw'):
            app_catalog.manifest(missing,'a'*40,3,'aarch64',native_gpu=True)

    def test_native_catalog_is_not_silently_selected_on_other_targets(self):
        for arch in ['x86_64','riscv64','unknown']:
            with self.assertRaises(ValueError):app_catalog.catalog(arch,native_gpu=True)


if __name__=='__main__':unittest.main()
